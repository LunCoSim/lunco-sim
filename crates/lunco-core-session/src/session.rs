//! Networking authority substrate — always-on, **no wire dependency**.
//!
//! These resources are the seam the optional `lunco-networking` layer drives,
//! and the gate every wire-applied command passes through. In single-player
//! ([`NetworkRole::Standalone`], [`NetworkRole::is_authoritative`]` == true`) the
//! gate trivially passes and nothing is ever serialized — the *same* codepath as multiplayer
//! (the listen-server model), no second branch. This is D7: the substrate is
//! always compiled in; only the wire is feature-gated.
//!
//! ## Why this is a separate core-session package
//!
//! The boundary rule: **a type stays here only if a crate that does NOT depend
//! on `lunco-networking` consumes it.** Everything below passes that test —
//! [`NetworkRole`]/[`NetStatus`] gate systems across cosim, sandbox, scripting,
//! autopilot, workbench and the usd projections; [`SessionRegistry`]/
//! [`SessionRbac`]/[`AuthorityRole`] are the possession/RBAC substrate read by
//! avatar, controller, autopilot and the mission-control UI; the pending
//! session-input queue, ordered fixed-tick commit boundary, and bounded capture
//! stream are owned here while domain crates supply payload consumers; prediction
//! logs ([`OwnedInputLog`], [`BufferedClientInputs`], [`AppliedInputSeq`],
//! [`LocalDriveInput`]) are written by `lunco-controller` every frame;
//! the replication/prediction markers ([`NetReplicate`],
//! [`NetExcluded`], [`PredictedDynamic`], [`NotPredictable`],
//! [`ArticulatedVehicle`], [`ArticulatedLink`], [`OwnedLocally`],
//! [`SkipContentStamp`], [`NetSpawn`], [`PendingReplicatedSpawns`]) are stamped
//! or read by `lunco-usd-sim` / `lunco-scene-commands` / `lunco-cosim` /
//! `lunco-mobility` and friends. Types whose only producer AND consumer is the
//! wire layer itself (the wire
//! `SnapshotSample`/`IncomingSnapshots`, the `DivergenceStats` desync gauge,
//! `PendingCorrection`, `ContactPredictable`) moved to
//! `lunco-networking-core/src/session.rs` — new net-only state belongs there, not here.

use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use lunco_command_contracts::{Reject, SessionId};
use lunco_telemetry_core::{OrderedTelemetryEvent, Severity, TelemetryEvent, TelemetryValue};
use std::{
    collections::{HashMap, HashSet, VecDeque},
    sync::Arc,
};

/// Default WebTransport port for the listen-server / host and for any client
/// address that omits an explicit port. Single source of truth for the `5888`
/// that `--host`, `--connect`, the in-sim Connect panel, the wasm deep-link, and
/// the deploy scripts all default to. Lives in core-session (no wire dep) so every crate
/// — even ones without a `lunco-networking` dependency (e.g. the workbench
/// Network menu) — can reference one constant.
pub const DEFAULT_HOST_PORT: u16 = 5888;

/// The public server everyone who has LunCoSim may join.
pub const PUBLIC_SERVER_ADDRESS: &str = "sandbox.lunco.space:5888";

/// Which side of the wire is this process? Drives three decisions:
/// capture (`Standalone` never serializes), id minting (`Host` mints
/// [`lunco_core::Provenance::Authoritative`]), and apply (`Host` authorizes).
#[derive(Resource, Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NetworkRole {
    /// Single-process; the wire is inert. Default — single-player is the
    /// zero-config case.
    #[default]
    Standalone,
    /// Listen-server (host-client) or dedicated server. Authoritative: mints
    /// ids, owns authority, ferries snapshots out.
    Host,
    /// Pure client; defers identity + authority to the host, applies snapshots.
    Client,
}

impl NetworkRole {
    pub fn is_host(self) -> bool {
        matches!(self, NetworkRole::Host)
    }
    /// `true` for `Host` and `Client` — i.e. the wire is live and capture should
    /// serialize locally-originated commands.
    pub fn is_networked(self) -> bool {
        !matches!(self, NetworkRole::Standalone)
    }
    /// This peer is the identity + authority owner of its own world: it **mints**
    /// [`lunco_core::GlobalEntityId`]s (the `is_authoritative` gate in
    /// the identity-admission system) and authorizes control. `true` for `Host`
    /// (listen/dedicated server) and `Standalone` (single-player is its own
    /// authority); `false` only for a pure `Client`, which defers identity to the
    /// host and pins host-allocated ids via replication.
    ///
    /// **This is THE single source of truth for "am I authoritative".** It used to
    /// be duplicated in a separate `IsServer(bool)` resource set by hand at three
    /// sites (startup / `JoinServer` / `LeaveServer`); the two drifted — a
    /// standalone sandbox was `Standalone` *and* `IsServer(false)`, so runtime
    /// (palette) spawns got no id and a `piloted`-gated lander went dead. Deriving
    /// it here makes that drift unrepresentable.
    pub fn is_authoritative(self) -> bool {
        matches!(self, NetworkRole::Standalone | NetworkRole::Host)
    }
}

/// Human-readable networking status for the status bar. Always present
/// (default = no networking in this build → no chip). The optional
/// `lunco-networking` adapter populates it; the workbench reads it with **no**
/// lightyear / lunco-networking dependency — the same always-on-seam trick the
/// substrate uses everywhere (D7).
#[derive(Resource, Clone, Debug, Default)]
pub struct NetStatus {
    /// Host / Client / Standalone.
    pub role: NetworkRole,
    /// Endpoint label: the host's listen `:PORT`, or the client's `host:port`.
    pub endpoint: String,
    /// Host: count of connected clients. Client: `1` once connected, else `0`.
    pub peers: u32,
    /// Client: handshake completed (session assigned). Always `true` on a host.
    pub connected: bool,
    /// Suggested address to pre-fill the Connect field (page origin on wasm,
    /// `127.0.0.1:5888` on native). Set by the `lunco-networking` adapter, so an
    /// empty hint says that this build has no networking ([`Self::available`]).
    pub connect_hint: String,
    /// **Host only**: best-guess `LAN_IP:port` a guest on the same network should
    /// dial, pre-filled into the *Copy invite link* address field. Seeded by the
    /// host adapter (primary non-loopback IPv4). Empty on clients / off-LAN.
    pub invite_hint: String,
    /// **Host only**: this run's self-signed cert digest (bare hex), embedded in
    /// the invite link's `#fragment` so a browser guest can pin a self-signed
    /// host. Empty when serving a CA cert (guests need no digest then).
    pub invite_digest: String,
    /// **Client only**: the share of the requested simulation rate the host
    /// achieves, while it cannot keep up with it. `None` when it does.
    pub host_rate_share: Option<f64>,
    /// Why the last session could not start, or why it ended. Empty = no error.
    /// Cleared when a new connect attempt starts.
    pub last_error: String,
    /// The server a clicked connect link asks to join, until this computer's
    /// user joins it or dismisses the link. A link never joins by itself.
    pub link_request: Option<ConnectLinkRequest>,
}

/// What a connect link asks this computer to join.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConnectLinkRequest {
    /// `host:port`: a hostname or `ip:port`.
    pub address: String,
    /// Self-signed certificate digest to pin, or empty for CA validation.
    pub digest: String,
}

impl NetStatus {
    /// Whether this build can host or join a session.
    pub fn available(&self) -> bool {
        !self.connect_hint.is_empty()
    }
}

/// Client: the host did not apply a command this peer sent. The sync runtime
/// triggers it from the host's answer; it is this peer's only notice, because
/// a client applies its own commands optimistically.
#[derive(Event, Clone, Debug)]
pub struct CommandRefusedByHost {
    /// Short type name of the refused command.
    pub command: String,
    pub reason: String,
}

/// How many refusals [`RefusedCommands`] keeps.
const REFUSED_COMMANDS_KEPT: usize = 16;

/// Client: the host's refusals of this peer's commands.
#[derive(Resource, Debug, Default)]
pub struct RefusedCommands {
    /// Refusals received since this process started.
    pub total: u64,
    /// The latest refusals as `(command, reason)`, oldest first.
    recent: VecDeque<(String, String)>,
}

impl RefusedCommands {
    pub fn record(&mut self, refusal: &CommandRefusedByHost) {
        self.total += 1;
        if self.recent.len() == REFUSED_COMMANDS_KEPT {
            self.recent.pop_front();
        }
        self.recent
            .push_back((refusal.command.clone(), refusal.reason.clone()));
    }

    /// The latest refusals as `(command, reason)`, oldest first.
    pub fn recent(&self) -> impl Iterator<Item = (&str, &str)> {
        self.recent
            .iter()
            .map(|(command, reason)| (command.as_str(), reason.as_str()))
    }
}

/// This peer's own session id. [`SessionId::LOCAL`] until a client handshake
/// replaces it. Stamped as `origin` on every outgoing mutation so the host can
/// attribute authority.
#[derive(Resource, Clone, Copy, Debug)]
pub struct LocalSession(pub SessionId);

impl Default for LocalSession {
    fn default() -> Self {
        Self(SessionId::LOCAL)
    }
}

/// Set to `Some(origin)` for the duration of a *wire-applied* command's trigger.
/// Read by:
/// - command **capture** observers → suppress the echo (don't re-serialize a
///   command that just arrived from the wire);
/// - **possession** → skip local camera-binding for a *remote* origin (the host
///   has no camera for a remote player; it only records authority).
///
/// `None` ⇒ the command originated locally on this peer.
#[derive(Resource, Clone, Copy, Debug, Default)]
pub struct SyncApplyGuard(pub Option<SessionId>);

impl SyncApplyGuard {
    pub fn is_from_sync(&self) -> bool {
        self.0.is_some()
    }
}

/// How [`SessionRegistry::claim`] arbitrates competing possession claims.
///
/// The default models "one user → one rover": a vessel already controlled by
/// another session can't be taken. [`PossessionPolicy::LastWins`] instead lets
/// anyone grab any vessel, stealing it from its previous owner (who is dropped
/// via the client's `enforce_ownership` once the new ownership table
/// propagates). **Host-authoritative** — the host's policy governs the actual
/// claim; clients read it only for an optimistic UI / camera-bind gate
/// ([`SessionRegistry::may_possess`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PossessionPolicy {
    /// First claim wins; not stealable. Default ("one user, one rover").
    #[default]
    Exclusive,
    /// Most recent claim wins; steals the vessel from its prior owner.
    LastWins,
}

/// Server-side ownership: which session may issue authoritative commands against
/// which entity (keyed by [`lunco_core::GlobalEntityId`] raw `u64`). The home of the
/// single [`authorize`] gate. On a pure client this stays empty (the client
/// trusts the host); the client's optimistic local apply is gated by
/// [`SyncApplyGuard`] / [`NetworkRole`], not by ownership.
#[derive(Resource, Default, Debug, Clone)]
pub struct SessionRegistry {
    /// rover gid → owning session.
    owners: HashMap<u64, SessionId>,
    /// Arbitration rule consulted by [`Self::claim`] / [`Self::may_possess`].
    /// Survives [`Self::replace_all`] (only the owner table is replaced).
    policy: PossessionPolicy,
}

impl SessionRegistry {
    /// Record `session` as the owner of `gid`, arbitrated by the current
    /// [`PossessionPolicy`]:
    /// - `Exclusive` (default): returns `Err(current_owner)` if a *different*
    ///   session already owns it (not stealable). Idempotent for the same session.
    /// - `LastWins`: always succeeds, stealing the vessel from any prior owner.
    pub fn claim(&mut self, session: SessionId, gid: u64) -> Result<(), SessionId> {
        match self.policy {
            PossessionPolicy::LastWins => {
                self.owners.insert(gid, session);
                Ok(())
            }
            PossessionPolicy::Exclusive => match self.owners.get(&gid) {
                Some(&cur) if cur != session => Err(cur),
                _ => {
                    self.owners.insert(gid, session);
                    Ok(())
                }
            },
        }
    }

    /// Optimistic-bind gate for the *claiming* peer (client camera-bind / UI
    /// enable). `true` if `session` may take `gid` under the current policy.
    /// Host arbitration still happens in [`Self::claim`]; this only avoids an
    /// obviously-doomed optimistic bind under `Exclusive`.
    pub fn may_possess(&self, session: SessionId, gid: u64) -> bool {
        match self.policy {
            PossessionPolicy::LastWins => true,
            PossessionPolicy::Exclusive => self.owners.get(&gid).is_none_or(|&cur| cur == session),
        }
    }

    /// The arbitration rule currently in force.
    pub fn policy(&self) -> PossessionPolicy {
        self.policy
    }

    /// Set the arbitration rule (host-authoritative).
    pub fn set_policy(&mut self, policy: PossessionPolicy) {
        self.policy = policy;
    }

    pub fn owner_of(&self, gid: u64) -> Option<SessionId> {
        self.owners.get(&gid).copied()
    }

    pub fn owns(&self, session: SessionId, gid: u64) -> bool {
        self.owners.get(&gid) == Some(&session)
    }

    /// Release the claim for one entity that is leaving the scene.
    ///
    /// Global entity ids are stable across scene replacement, so ownership
    /// must be removed before the replacement projection can reuse the id.
    /// Returns the session that held the claim, if any.
    pub fn clear_gid(&mut self, gid: u64) -> Option<SessionId> {
        self.owners.remove(&gid)
    }

    /// Free every entity a dropped session held; returns the freed gids so the
    /// caller can release the corresponding `ControlLink`s (G5).
    pub fn release_session(&mut self, session: SessionId) -> Vec<u64> {
        let freed: Vec<u64> = self
            .owners
            .iter()
            .filter_map(|(&gid, &s)| (s == session).then_some(gid))
            .collect();
        for gid in &freed {
            self.owners.remove(gid);
        }
        freed
    }

    /// Free every entity a session held except `keep_gid`.
    ///
    /// Possession is a single active authority per session. A handoff must
    /// therefore release the old claims before retaining the selected target;
    /// keeping the target in the table makes the operation idempotent when the
    /// session clicks the already-possessed vessel again.
    pub fn release_session_except(&mut self, session: SessionId, keep_gid: u64) -> Vec<u64> {
        let freed: Vec<u64> = self
            .owners
            .iter()
            .filter_map(|(&gid, &s)| (s == session && gid != keep_gid).then_some(gid))
            .collect();
        for gid in &freed {
            self.owners.remove(gid);
        }
        freed
    }

    /// Every entity `session` owns, in id order.
    pub fn gids_of(&self, session: SessionId) -> Vec<u64> {
        let mut gids: Vec<u64> = self
            .owners
            .iter()
            .filter_map(|(&gid, &owner)| (owner == session).then_some(gid))
            .collect();
        gids.sort_unstable();
        gids
    }

    /// Snapshot the full `(gid, session)` table — the host broadcasts this so
    /// clients hold the same authoritative ownership view.
    pub fn snapshot(&self) -> Vec<(u64, u64)> {
        self.owners.iter().map(|(&g, &s)| (g, s.0)).collect()
    }

    /// Replace the whole table from a host broadcast (client side). Idempotent;
    /// the host's table is authoritative.
    pub fn replace_all(&mut self, entries: impl IntoIterator<Item = (u64, SessionId)>) {
        self.owners = entries.into_iter().collect();
    }
}

/// Global mapping of SessionId (raw u64) to username strings.
///
/// On the host, this accumulates user profile updates. The host then
/// broadcasts this mapping to all clients so they can render names above
/// possessed rovers.
#[derive(Resource, Default, Debug, Clone)]
pub struct SessionProfiles {
    pub profiles: HashMap<u64, String>,
    pub colors: HashMap<u64, [u8; 3]>,
}

/// The user whose view this process shows instead of its own.
///
/// The session layer keeps it; the World that owns the window moves the camera.
#[derive(Resource, Clone, Copy, Debug, Default, PartialEq)]
pub struct FollowedUser {
    /// The followed session, `None` while the user looks for themselves.
    pub session: Option<u64>,
    /// The latest view of that user; `None` until one arrives.
    pub view: Option<UserViewPose>,
    /// Counts the requests, so following the same user again is a new one.
    pub request: u64,
}

impl FollowedUser {
    /// Follow another user, or nobody.
    pub fn follow(&mut self, session: Option<u64>) {
        self.session = session;
        self.view = None;
        self.request += 1;
    }
}

/// Where a user's scene camera is, in the active physics frame.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct UserViewPose {
    pub eye: bevy::math::DVec3,
    pub rotation: bevy::math::DQuat,
}

/// The role defining the user's capabilities in the session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum AuthorityRole {
    /// Owner has master authority over all space systems and can delegate subsystems.
    Owner,
    /// Operators can command the specific subsystems they have been granted.
    Operator,
    /// Observers have read-only telemetry access.
    Observer,
    /// Autonomous AI agent with restricted subsystem control.
    AiAgent,
}

impl AuthorityRole {
    /// Does holding `self` satisfy a requirement for `required`?
    ///
    /// This is a small **lattice**, not a linear rank: `Owner` satisfies
    /// everything; `Operator` and `AiAgent` each satisfy their own role plus
    /// the read-only `Observer` floor, but are **incomparable** to each other
    /// (an Operator is not an AiAgent, nor vice-versa). `Observer` satisfies
    /// only `Observer`. Centralising the rule here (an exhaustive match on
    /// `self`) means adding a new role is a compile error until its privileges
    /// are stated — it can't silently inherit a permissive tuple arm.
    pub fn satisfies(self, required: AuthorityRole) -> bool {
        use AuthorityRole::*;
        match self {
            Owner => true,
            Operator => matches!(required, Operator | Observer),
            AiAgent => matches!(required, AiAgent | Observer),
            Observer => matches!(required, Observer),
        }
    }
}

/// Information representing a user's active session, ready for Authn/Authz.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct UserSession {
    /// The unique network session ID.
    pub session_id: SessionId,
    /// The username associated with the session.
    pub username: String,
    /// The active authorization role.
    pub role: AuthorityRole,
    /// Whether the user has completed authentication.
    pub authenticated: bool,
    /// An optional cryptographically secure token/ticket for verification.
    pub token: Option<String>,
}

/// Role-Based Access Control registry for all active sessions.
#[derive(Resource, Default, Debug, Clone)]
pub struct SessionRbac {
    pub sessions: HashMap<u64, UserSession>,
}

impl SessionRbac {
    /// Evaluates if a given session is authorized to perform an action requiring a specific role.
    pub fn is_authorized(&self, session_id: SessionId, required_role: AuthorityRole) -> bool {
        let Some(session) = self.sessions.get(&session_id.0) else {
            return false;
        };
        if !session.authenticated {
            return false;
        }
        // A trusted session must carry a **server-issued token**. The host mints one
        // per connection (`on_server_connected`) and for its own Owner session
        // (`setup_host_rbac`); a session that reached the map without a token is
        // not authorized. Roles are assigned by the host, never by a profile name.
        if session.token.is_none() {
            return false;
        }
        // Role-lattice check lives on `AuthorityRole::satisfies` (Owner ⊇ all;
        // Operator/AiAgent ⊇ Observer but mutually incomparable) so the policy
        // is defined once on the type, not hand-rolled per call site.
        session.role.satisfies(required_role)
    }
}

/// Suppress the USD loader's automatic [`lunco_core::Provenance::Content`] stamping
/// for a runtime-instanced subtree. Runtime instances get server-allocated
/// identity (root `Authoritative`, children left un-networked) rather than
/// content-derived ids — otherwise two instances of the same asset would derive
/// the **same** id and collide (design in git history). Placed on the spawn
/// root; the loader skips its `Content` stamp for the root and its descendants.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct SkipContentStamp;

/// The host replicates this entity's `Transform` to clients via snapshots.
/// Added to runtime-spawned networked roots (rovers). Carried on the client
/// proxy too so tooling can see it.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct NetReplicate;

/// **Delivered chassis motion for client-side animation.** A replicated proxy
/// rover is pinned `Kinematic` with its avian velocity zeroed every frame
/// (`force_kinematic_proxies`), so the local wheel-spin model would see a
/// standstill and never roll. The host's authoritative chassis velocity already
/// rides every snapshot (`SnapshotEntry::lv`/`av`); the client's
/// `interpolate_proxies` stamps it here so the *animation* systems (wheel spin)
/// can read the real ground speed without that velocity ever driving avian
/// integration (which would make the kinematic body glide between snapshots).
///
/// This is the "sync the motion, derive the animation" boundary: chassis pose +
/// velocity are synced; wheel rotation/suspension are recomputed locally from
/// them. Present only on client proxies; absent on host/standalone/owned bodies
/// (which read their live avian velocity instead).
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct ReplicatedChassisMotion {
    /// Authoritative chassis linear velocity (world m/s), from the latest snapshot.
    pub lin: bevy::math::DVec3,
    /// Authoritative chassis angular velocity (world rad/s), from the latest snapshot.
    pub ang: bevy::math::DVec3,
}

/// The axle of a vehicle wheel that is a rigid body of its own. Projected with
/// the wheel on both peers. The host measures the wheel's turning about it and
/// a client that takes the vehicle over starts the wheel with that turning.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct WheelAxle {
    /// The body the wheel is mounted on.
    pub carrier: Entity,
    /// Unit axle direction in the wheel body's frame.
    pub axle: bevy::math::DVec3,
}

/// Client-only: how a followed wheel turns on the host at the displayed time.
/// Written by the netcode, read by the systems that place and draw the wheel.
#[derive(Component, Clone, Copy, Debug, Default, PartialEq)]
pub struct ReplicatedWheelSpin {
    /// Rate about [`WheelAxle::axle`] relative to the carrier, rad/s.
    pub rate: f64,
}

/// **Client-side predict-own marker:** this session owns *and locally predicts*
/// this replicated body (its possessed rover). Maintained only on a client, by
/// `maintain_owned_locally`, from the authoritative [`SessionRegistry`] +
/// [`LocalSession`] — inserted when this peer owns the gid, removed when
/// ownership lapses (released / stolen).
///
/// It is the single classifier the predict-own seams read: the owned body is
/// excluded from kinematic-pinning and snapshot interpolation, runs its own
/// avian + mobility step (so input feels crisp, not `INTERP_DELAY` behind), and
/// is smooth-corrected toward authoritative snapshots instead of hard-applied.
/// **Never present on host/standalone** — those peers simulate every body
/// authoritatively, so no per-body distinction is needed there.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct OwnedLocally;

/// A correction moved `body`, and the articulated links below it, in this fixed
/// step without the dynamics. The client's correction drain writes it before
/// [`lunco_core_runtime::ControlDacSet`].
///
/// An owner that remembers where such a body stands on its support re-seats
/// that memory in the same step, so it does not pull the body back.
#[derive(Message, Clone, Copy, Debug, PartialEq, Eq)]
pub struct BodyPoseCorrected {
    pub body: Entity,
}

/// Client-side marker: this client simulates the replicated body's physics
/// although it supplies it no input: a loose prop or a remote vehicle that a
/// body it drives comes near. Like [`OwnedLocally`] it is excluded from
/// kinematic pinning and snapshot interpolation and runs its own avian step,
/// on the timeline of the driven body, so a push resolves in the step it
/// happens. Each snapshot is compared with the state this client predicted
/// for the snapshot's instant (`reconcile_predicted_dynamic`). Never on
/// host/standalone, and never on a body that carries [`NotPredictable`].
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct PredictedDynamic;

/// **Opaque-body guard** (design in git history): this body's motion is
/// **not locally computable** — it is driven by forces the client does not run
/// (primarily **cosim / Modelica** bodies: a balloon's buoyancy, a thruster, any
/// `SimComponent`-forced prop). Such a body must be excluded from *every*
/// predicted set even if it is owned or in contact with something predicted, and
/// always falls back to the interpolated proxy path. The discriminator is
/// computability, not ownership (Gap C): predicting a cosim body would run
/// physics the client can't reproduce, so it would diverge and rubber-band every
/// snapshot. Stamped at the cosim takeover site (where a `SimComponent` is
/// attached to a physics body, in `lunco-usd-sim`'s cosim install) and respected
/// by `maintain_predicted_dynamic` (Phase B). It is the hard backstop that keeps
/// Phase B's structural `SkipContentStamp` guard from being the *only* thing
/// standing between a cosim body and the predictor. Always-on substrate; harmless
/// on host/standalone (nothing predicts there).
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct NotPredictable;

/// **Articulated-body guard:** this entity is the ROOT of a vehicle: a
/// multi-body assembly whose other rigid bodies are joined below it by physics
/// joints (chassis, then suspension sliders, knuckles or rockers, then wheels).
/// The root must **never be single-body predicted** on a client: making only the
/// chassis `Dynamic` and state-reconciling its pose/velocity each snapshot while
/// the jointed links stay pose-forced violates the joint constraints every
/// snapshot, and the solver injects energy until the rover flips. A remote
/// vehicle is therefore a fully pose-forced assembly: a *kinematic proxy* root
/// and kinematic links (the joints are inert between two kinematic bodies), so
/// it physically cannot flip (`maintain_predicted_vehicles` excludes
/// `With<ArticulatedVehicle>`). The vehicle a client drives is simulated locally
/// as a whole: the root and every link.
///
/// Derived declaratively from the USD joint graph by `lunco-usd-sim`'s
/// `process_usd_sim_prims` on both peers: the root of a joint tree that carries a
/// declared vehicle wheel, or a `PhysicsArticulationRootAPI` prim. Only the
/// client reads it. Single-body (raycast) rovers never carry it and predict
/// normally.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct ArticulatedVehicle;

/// **Articulated link:** this entity is a rigid body jointed, directly or through
/// other links, below an [`ArticulatedVehicle`] root. Derived from the USD joint
/// graph by `lunco-usd-sim`'s `process_usd_sim_prims`.
/// - `maintain_owned_locally` skips it: a link is never owned in the registry
///   (only the root's gid is claimed), so without this it would strip the
///   `OwnedLocally` that `propagate_owned_to_links` mirrors onto it.
/// - `propagate_owned_to_links` mirrors the root's `OwnedLocally` onto it, so an
///   owned vehicle's links run local predicted physics instead of being
///   pose-forced.
///
/// A link replicates like any other body, except a wheel, which carries
/// [`NetExcluded`] because a client places a proxy wheel on its carrier and turns
/// it by [`ReplicatedWheelSpin`].
///
/// Always-on substrate; only the client reads it. Stamped on both peers.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct ArticulatedLink;

/// **Replication opt-out:** the USD scene explicitly excludes this body from
/// network replication (`lunco:net:replicate = false` or `lunco:net:authority =
/// "local"`). The membership pass (`apply_net_replication`) skips a body carrying
/// this marker, so it never gets [`NetReplicate`] and stays a purely local,
/// client-side/standalone body. Stamped at USD load by the policy derivation in
/// `lunco-usd-sim` (`derive_net_policy`); the declarative counterpart to the
/// always-on default "every non-static rigid body replicates". Both peers stamp
/// it deterministically from the same authored attribute. See
/// `crates/lunco-networking/USD_REPLICATION_POLICY.md`.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct NetExcluded;

/// Server-side record of a runtime spawn the host must replicate to clients,
/// carrying the catalog id + spawn pose so peers can reconstruct the
/// geometry locally (M1) pinned to the host-allocated id. Added to the spawn
/// root on the host; a wire system reads it once the id is minted.
#[derive(Component, Clone, Debug)]
pub struct NetSpawn {
    pub entry_id: String,
    pub position: DVec3,
    pub rotation: DQuat,
}

pub use lunco_workspace::{ReplicatedSceneOwner, ReplicationOwner, ReplicationScope};

/// Exact replicated lifetime retired by its scene or transport owner.
/// Consumers cancel only work admitted under this immutable owner snapshot.
#[derive(Event, Clone, Debug)]
pub struct ReplicationOwnerRetired {
    pub owner: ReplicationOwner,
}

/// The scene of the host is downloaded, verified and mounted on this client,
/// and is about to load. Consumers prepare here what its first program needs.
#[derive(Event, Clone, Debug)]
pub struct ReplicatedSceneMounted {
    pub scene: ReplicatedSceneOwner,
    /// Folder of the host's Twin inside the mount: empty, or ending in `/`.
    pub twin_prefix: String,
    /// The files the host's manifest names, relative to the mount.
    pub files: Vec<String>,
}

/// Exact ECS lifetime of the current client transport. Entity generations
/// prevent a delayed disconnect from ending a replacement connection.
#[derive(Resource, Default, Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClientConnection(pub Option<Entity>);

#[derive(Resource, Default, Clone, Debug)]
pub struct ReplicatedScene(pub Option<ReplicatedSceneOwner>);

/// Current admitted client lifetime, read from the existing session resources.
/// A stale mount cannot authorize work after its exact transport is replaced.
pub fn current_replication_owner(
    connection: Option<&ClientConnection>,
    scene: Option<&ReplicatedScene>,
) -> Option<ReplicationOwner> {
    let connection = connection?.0?;
    match scene.and_then(|scene| scene.0.as_ref()) {
        Some(scene) if scene.connection == connection => Some(ReplicationOwner::Twin {
            scene: scene.clone(),
        }),
        Some(_) => None,
        None => Some(ReplicationOwner::Application { connection }),
    }
}

/// World adapter for owner consumers outside ECS parameter systems.
pub fn current_replication_owner_in(world: &World) -> Option<ReplicationOwner> {
    current_replication_owner(
        world.get_resource::<ClientConnection>(),
        world.get_resource::<ReplicatedScene>(),
    )
}

/// One replicated spawn the host told us to instantiate locally, pinned to the
/// host-allocated `gid` (M1 content-reconstruction: geometry loads locally,
/// identity comes from the host). Filled by the wire layer on a client; drained
/// by the spawn domain (`lunco-luncosim-edit-core`).
#[derive(Clone, Debug)]
pub struct ReplicatedSpawn {
    pub connection: Entity,
    pub host_twin: lunco_workspace::TwinId,
    pub gid: u64,
    pub entry_id: String,
    pub position: DVec3,
    pub rotation: DQuat,
}

/// Queue of [`ReplicatedSpawn`]s awaiting local instantiation on a client.
#[derive(Resource, Default)]
pub struct PendingReplicatedSpawns {
    jobs: Vec<ReplicatedSpawn>,
    retired: std::collections::HashSet<(Entity, lunco_workspace::TwinId)>,
}

impl PendingReplicatedSpawns {
    pub fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }
    pub fn clear(&mut self) {
        self.jobs.clear();
        self.retired.clear();
    }
    pub fn retain_connection(&mut self, connection: Entity) {
        self.jobs.retain(|job| job.connection == connection);
        self.retired.retain(|(owner, _)| *owner == connection);
    }
    pub fn admit(&mut self, job: ReplicatedSpawn) -> bool {
        if self.retired.contains(&(job.connection, job.host_twin)) {
            return false;
        }
        self.jobs.push(job);
        true
    }
    pub fn cancel_for(&mut self, connection: Entity, owner: lunco_workspace::TwinId, gid: u64) {
        self.jobs
            .retain(|job| job.connection != connection || job.host_twin != owner || job.gid != gid);
    }
    pub fn is_retired(&self, connection: Entity, owner: lunco_workspace::TwinId) -> bool {
        self.retired.contains(&(connection, owner))
    }
    pub fn retire(&mut self, connection: Entity, host_twin: lunco_workspace::TwinId) {
        self.retired.insert((connection, host_twin));
        self.jobs
            .retain(|job| job.connection != connection || job.host_twin != host_twin);
    }
    pub fn drain_for(&mut self, owner: &ReplicatedSceneOwner) -> Vec<ReplicatedSpawn> {
        let (ready, waiting) =
            std::mem::take(&mut self.jobs)
                .into_iter()
                .partition(|job: &ReplicatedSpawn| {
                    job.connection == owner.connection && job.host_twin == owner.host_twin
                });
        self.jobs = waiting;
        ready
    }
}

/// One ordered input action shared by live control and prediction.
#[derive(Clone, Debug, PartialEq)]
pub enum PortControlAction {
    /// Atomically replace the named persistent controller levels.
    Writes(Vec<(String, f64)>),
    /// Release both hold layers of one named input.
    ReleasePort(String),
    /// Release every hold layer addressed to this endpoint.
    ReleaseControl,
}

/// One successfully applied vessel action and its complete controller levels.
/// Authored-program layers retain their own owner.
#[derive(Clone, Debug, PartialEq)]
pub struct InputFrame {
    pub seq: u32,
    pub tick: u64,
    pub producer: SessionId,
    pub action: PortControlAction,
    pub control_levels: Vec<(String, f64)>,
}

/// A co-simulation owner has committed one client control action. Network
/// capture and controller presentation consume this receipt, never an intent
/// whose validation or fixed-tick admission is still pending.
#[derive(Event, Clone, Debug)]
pub struct PortControlCommitted {
    pub target: Entity,
    pub frame: InputFrame,
}

/// Maximum retained client frames; an acknowledgement retires their prefix.
pub const MAX_PREDICTED_INPUT_FRAMES: usize = 128;
/// Activity threshold used by prediction membership for an admitted input.
pub const PREDICTION_INPUT_ACTIVITY_EPS: f64 = 1e-3;

/// Per-vessel input log: a monotonic `seq` counter plus the unacked frames.
#[derive(Default)]
pub struct VesselInputLog {
    /// Next sequence number to assign (monotonic per vessel; `seq` 0 is reserved
    /// for "no input applied yet" in the snapshot ack).
    pub next_seq: u32,
    /// Unacked input frames, oldest first (the reconcile drops `seq <= acked`).
    pub frames: VecDeque<InputFrame>,
    /// Client-only: the most recent `SimTick` at which THIS peer supplied or
    /// still held **nonzero** control input to this vessel. Prediction membership keys off it
    /// (computability, not ownership — see design in git history): a
    /// vessel you possess but are *not actively driving* is dominated by external
    /// forces you can't reproduce locally, so it must fall back to the interpolated
    /// proxy path instead of free-running a local prediction with no correction.
    /// Stamped regardless of `OwnedLocally` so the first nonzero frame can
    /// *bootstrap* prediction. `0` = never driven by this peer.
    pub last_active_tick: u64,
    /// Client-only: `(seq, step)` for the newest acknowledged frame and every
    /// frame after it, where `step` is the local prediction step that first
    /// integrated the frame.
    pub integrated: VecDeque<(u32, u64)>,
}

/// Client-side unacked input logs keyed by [`lunco_core::GlobalEntityId`] raw `u64`.
/// Populated only for vessels this peer owns + predicts (`OwnedLocally`); the
/// reconcile drops acked frames.
/// Empty on host/standalone.
#[derive(Resource, Default)]
pub struct OwnedInputLog(pub HashMap<u64, VesselInputLog>);

/// Semantic input admitted at a fixed-step boundary for whole-session capture.
///
/// This stream has a different lifetime and record shape from
/// [`OwnedInputLog`], which exists only for per-vessel prediction.
/// Session records retain stable identities and semantic names rather than ECS
/// entity bits or controller-local masks.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct SessionInputRecord {
    /// Typed producer identity available at the admission boundary.
    pub producer: SessionInputProducer,
    /// Stable target identity for this input.
    pub target: lunco_core::GlobalEntityId,
    /// Committed scene generation that admitted the target.
    pub scene_generation: u64,
    /// Fixed simulation tick at which the input was consumed.
    pub effective_tick: u64,
    /// Shared per-tick sequence assigned at session-input admission.
    pub sequence: u64,
    /// Typed semantic input payload.
    pub payload: SessionInputPayload,
}

impl SessionInputRecord {
    /// Validate the stable identity, producer, ordering stamp, and payload
    /// contract before retaining or replaying this record.
    pub fn validate(&self) -> Result<(), String> {
        if self.sequence == 0 {
            return Err("session input record has no admitted per-tick sequence".to_owned());
        }
        validate_session_input(
            self.producer,
            self.target,
            self.scene_generation,
            &self.payload,
            true,
        )
    }
}

/// Producer class and identity retained with an admitted session input.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum SessionInputProducer {
    /// Physical controller attached to the local input session.
    PhysicalController { session_id: SessionId },
    /// Command accepted through the external API transport. The caller assigns
    /// a nonzero identity that remains stable for that client across a session.
    ApiTransport { producer_id: u64 },
    /// Rhai command; Twin actor identity is retained when the caller has one.
    /// Actorless Rhai producers supply a stable nonzero identity.
    Rhai {
        route: Option<lunco_core::RuntimeRoute>,
        actor: Option<lunco_core::GlobalEntityId>,
        producer_id: Option<u64>,
    },
    /// In-process typed command with a caller assigned stable identity.
    DirectCommand { producer_id: u64 },
    /// Authenticated network peer session.
    Network { session_id: SessionId },
    /// Local user interaction associated with the current peer session.
    LocalUser { session_id: SessionId },
    /// Internal simulation-owner lifecycle action, such as releasing disconnected input holds.
    RuntimeLifecycle,
    /// Reader of a device or service outside the simulation. The payload names
    /// what it read.
    ExternalSource,
}

impl SessionInputProducer {
    /// Classify a command producer using the shared whole-session input
    /// identity contract. `input_name` is used in validation messages.
    pub fn from_command_origin(
        origin: Option<lunco_core::CommandOrigin>,
        requested_producer_id: Option<u64>,
        input_name: &str,
    ) -> Result<Self, String> {
        let verb = if input_name == "semantic input" {
            "SimulateIntent"
        } else {
            input_name
        };
        if requested_producer_id == Some(0) {
            return Err(format!("{input_name} producer_id must be nonzero"));
        }
        match origin {
            Some(lunco_core::CommandOrigin::ApiTransport) => {
                let producer_id = requested_producer_id.ok_or_else(|| {
                    format!("API {input_name} requires a stable nonzero producer_id")
                })?;
                Ok(Self::ApiTransport { producer_id })
            }
            Some(lunco_core::CommandOrigin::Network { session_id }) => {
                if requested_producer_id.is_some() {
                    return Err(format!(
                        "network {input_name} uses its authenticated session; omit producer_id"
                    ));
                }
                Ok(Self::Network { session_id })
            }
            Some(lunco_core::CommandOrigin::LocalUser { session_id }) => {
                if requested_producer_id.is_some() {
                    return Err(format!(
                        "local-user {input_name} uses its session identity; omit producer_id"
                    ));
                }
                Ok(Self::LocalUser { session_id })
            }
            Some(lunco_core::CommandOrigin::Rhai { context, actor, .. }) => {
                let route = context.route.ok_or_else(|| {
                    format!("{verb} from Rhai requires a classified runtime route")
                })?;
                if route.scope.owns_scene() && actor.is_none() {
                    return Err(format!(
                        "{verb} from a Twin script requires a stable actor identity"
                    ));
                }
                let producer_id = match actor {
                    Some(_) if requested_producer_id.is_some() => {
                        return Err(format!(
                            "Twin Rhai {input_name} uses its stable actor identity; omit producer_id"
                        ));
                    }
                    Some(_) => None,
                    None => Some(requested_producer_id.ok_or_else(|| {
                        format!("actorless Rhai {input_name} requires a stable nonzero producer_id")
                    })?),
                };
                Ok(Self::Rhai {
                    route: Some(route),
                    actor,
                    producer_id,
                })
            }
            None => {
                let producer_id = requested_producer_id.ok_or_else(|| {
                    format!("direct typed {input_name} requires a stable nonzero producer_id")
                })?;
                Ok(Self::DirectCommand { producer_id })
            }
        }
    }

    /// Serialized producer class used by API and telemetry projections.
    pub const fn kind(self) -> &'static str {
        match self {
            Self::PhysicalController { .. } => "physical_controller",
            Self::ApiTransport { .. } => "api_transport",
            Self::Rhai { .. } => "rhai",
            Self::DirectCommand { .. } => "direct_command",
            Self::LocalUser { .. } => "local_user",
            Self::Network { .. } => "network",
            Self::RuntimeLifecycle => "runtime_lifecycle",
            Self::ExternalSource => "external_source",
        }
    }

    /// Caller-assigned stable identity, when the producer is not identified by
    /// its physical session or Twin actor.
    pub const fn stable_id(self) -> Option<u64> {
        match self {
            Self::ApiTransport { producer_id } | Self::DirectCommand { producer_id } => {
                Some(producer_id)
            }
            Self::Rhai { producer_id, .. } => producer_id,
            Self::PhysicalController { .. }
            | Self::LocalUser { .. }
            | Self::Network { .. }
            | Self::RuntimeLifecycle
            | Self::ExternalSource => None,
        }
    }
}

/// Stable payloads accepted by the session-input stream.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
pub enum SessionInputPayload {
    /// Complete held-intent state sampled from a physical controller at one
    /// fixed tick. Names use the canonical `UserIntent` spelling.
    PhysicalIntentFrame { intent_ids: Vec<String> },
    /// Admitted level-triggered intent change supplied by an API, Rhai, or
    /// direct typed command.
    SimulatedIntentChange {
        /// Canonical shared intent name.
        intent: String,
        /// Whether the producer held or released the intent.
        held: bool,
        /// Correlation id from the admitted typed command.
        correlation_id: u64,
    },
    /// Admitted discrete semantic edge supplied by an API, Rhai, or direct
    /// typed command.
    SemanticIntentEdge {
        /// Canonical shared intent name.
        intent: String,
        /// `pressed`, `released`, or `pulse`.
        edge: String,
        /// Correlation id from the admitted typed command.
        correlation_id: u64,
    },
    /// Runtime catalog spawn admitted at a fixed simulation boundary.
    RuntimeSpawn {
        /// Catalog identity resolved by the scene-command owner.
        entry_id: String,
        /// Stable identity of the active physics frame used by the request.
        active_frame: lunco_core::GlobalEntityId,
        /// Original command pose in the active physics frame, retained as f64.
        requested_position: [f64; 3],
        /// Original optional command quaternion in `(x, y, z, w)` order.
        requested_rotation: Option<[f64; 4]>,
        /// Correlation id returned by command admission and retained for replay.
        correlation_id: u64,
        /// Identity reserved by the session owner for the spawned runtime root.
        spawned_root: lunco_core::GlobalEntityId,
    },
    /// Discrete Modelica input change admitted for a fixed simulation tick.
    ModelicaInputChange {
        /// Declared Modelica input or scalar port name.
        name: String,
        /// Exact authored/runtime input value retained as `f64`.
        value: f64,
        /// Correlation id from the command or local interaction.
        correlation_id: u64,
    },
    /// Named generic input-port writes admitted for a fixed simulation tick.
    /// Values retain their original f64 representation and authored batch
    /// order; the port owner validates and applies them at commit.
    PortInputWrites {
        /// Ordered `(port_name, value)` input batch.
        writes: Vec<(String, f64)>,
        /// Correlation id from the admitted command.
        correlation_id: u64,
    },
    /// Atomic input writes across multiple stable targets at one fixed tick.
    /// The record's `target` is the first batch target in stable-ID order.
    PortInputTransaction {
        /// Per-target writes, ordered by stable target identity.
        batches: Vec<PortInputTargetWrites>,
        /// Correlation id from the admitted command.
        correlation_id: u64,
    },
    /// Release one named port hold at a fixed simulation tick.
    PortInputRelease {
        /// Port whose manual hold is released.
        name: String,
        /// Correlation id from the admitted command.
        correlation_id: u64,
    },
    /// Release every local setpoint hold for an endpoint at a fixed simulation
    /// tick in response to a command.
    ControlInputRelease {
        /// Correlation id from the admitted command.
        correlation_id: u64,
    },
    /// Release controller holds at a lifecycle boundary while preserving
    /// authored program setpoints.
    ControlInputsReleased,
    /// A participant replays recorded data: which artifact, and its content.
    /// Written when a capture starts and whenever the artifact is replaced, so
    /// the capture states every external value the run read.
    SourceArtifact {
        /// Address of the artifact.
        artifact: String,
        /// SHA-256 of its bytes, in lowercase hexadecimal.
        sha256: String,
    },
    /// A reading from a device or service, published as a telemetry event at
    /// its fixed tick. It belongs to the scene rather than to one participant,
    /// so the record's `target` is the scene's world grid.
    ExternalEvent {
        /// Name of the published event.
        name: String,
        /// What was read, exactly as scripts receive it.
        data: TelemetryValue,
    },
}

impl SessionInputPayload {
    /// Whether committing this payload right after `earlier`, at the same tick
    /// and for the same target, leaves nothing of `earlier`: it sets every input
    /// that `earlier` sets.
    fn replaces(&self, earlier: &Self) -> bool {
        let covers = |writes: &[(String, f64)], earlier: &[(String, f64)]| {
            earlier
                .iter()
                .all(|(name, _)| writes.iter().any(|(written, _)| written == name))
        };
        match (self, earlier) {
            (
                Self::ModelicaInputChange { name, .. },
                Self::ModelicaInputChange { name: earlier, .. },
            ) => name == earlier,
            (
                Self::PortInputWrites { writes, .. },
                Self::PortInputWrites {
                    writes: earlier, ..
                },
            ) => covers(writes, earlier),
            (
                Self::PortInputTransaction { batches, .. },
                Self::PortInputTransaction {
                    batches: earlier, ..
                },
            ) => earlier.iter().all(|earlier| {
                batches.iter().any(|batch| {
                    batch.target == earlier.target && covers(&batch.writes, &earlier.writes)
                })
            }),
            _ => false,
        }
    }
}

/// Whether every number in `value` is finite, so that a record compares equal
/// to its own replay.
fn is_finite_value(value: &TelemetryValue) -> bool {
    match value {
        TelemetryValue::F64(value) => value.is_finite(),
        TelemetryValue::Array(values) => values.iter().all(is_finite_value),
        TelemetryValue::Map(entries) => entries.values().all(is_finite_value),
        TelemetryValue::I64(_)
        | TelemetryValue::U64(_)
        | TelemetryValue::Bool(_)
        | TelemetryValue::String(_) => true,
    }
}

/// Named writes for one participant in a multi-target port transaction.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct PortInputTargetWrites {
    /// Stable target identity receiving these writes.
    pub target: lunco_core::GlobalEntityId,
    /// Ordered `(port_name, value)` input writes.
    pub writes: Vec<(String, f64)>,
}

fn validate_session_input(
    producer: SessionInputProducer,
    target: lunco_core::GlobalEntityId,
    scene_generation: u64,
    payload: &SessionInputPayload,
    allow_physical_frame: bool,
) -> Result<(), String> {
    if matches!(payload, SessionInputPayload::PhysicalIntentFrame { .. }) && !allow_physical_frame {
        return Err(
            "physical intent frames are admitted at their consuming fixed tick and cannot be deferred"
                .to_owned(),
        );
    }

    match payload {
        SessionInputPayload::PhysicalIntentFrame { intent_ids } => {
            let mut previous = None;
            for intent_id in intent_ids {
                let Some(intent) = lunco_control_core::parse_user_intent(intent_id) else {
                    return Err(format!(
                        "physical intent frame contains unknown intent '{intent_id}'"
                    ));
                };
                if intent.canonical_name() != intent_id {
                    return Err(format!(
                        "physical intent frame must use canonical intent names; found '{intent_id}'"
                    ));
                }
                if previous.is_some_and(|previous: &str| previous >= intent_id.as_str()) {
                    return Err(
                        "physical intent frame intent ids must be strictly sorted and unique"
                            .to_owned(),
                    );
                }
                previous = Some(intent_id.as_str());
            }
        }
        SessionInputPayload::SimulatedIntentChange { intent, .. }
        | SessionInputPayload::SemanticIntentEdge { intent, .. } => {
            let Some(parsed) = lunco_control_core::parse_user_intent(intent) else {
                return Err(format!("unknown semantic intent '{intent}'"));
            };
            if parsed.canonical_name() != intent {
                return Err(format!(
                    "session input intent must use canonical name '{}'",
                    parsed.canonical_name()
                ));
            }
            if let SessionInputPayload::SemanticIntentEdge { edge, .. } = payload {
                let Some(parsed) = lunco_control_core::SemanticIntentEdgeKind::parse(edge) else {
                    return Err(format!(
                        "unknown semantic edge '{edge}'; expected pressed, released, or pulse"
                    ));
                };
                if parsed.as_str() != edge {
                    return Err(format!(
                        "session input edge must use canonical name '{}'",
                        parsed.as_str()
                    ));
                }
            }
        }
        SessionInputPayload::RuntimeSpawn {
            entry_id,
            active_frame,
            requested_position,
            requested_rotation,
            correlation_id,
            spawned_root,
        } => {
            if entry_id.trim().is_empty() {
                return Err("runtime spawn requires a catalog entry id".to_owned());
            }
            if active_frame.get() == 0 {
                return Err("runtime spawn requires a stable active-frame identity".to_owned());
            }
            if requested_position.iter().any(|value| !value.is_finite()) {
                return Err("runtime spawn position must be finite".to_owned());
            }
            if let Some(rotation) = requested_rotation {
                let norm_squared = DQuat::from_array(*rotation).length_squared();
                if rotation.iter().any(|value| !value.is_finite())
                    || !norm_squared.is_finite()
                    || norm_squared == 0.0
                {
                    return Err(
                        "runtime spawn rotation must have a finite, nonzero magnitude".to_owned(),
                    );
                }
            }
            if *correlation_id == 0 {
                return Err("runtime spawn requires a nonzero correlation id".to_owned());
            }
            if spawned_root.get() == 0 {
                return Err("runtime spawn requires a reserved root identity".to_owned());
            }
        }
        SessionInputPayload::ModelicaInputChange {
            name,
            value,
            correlation_id,
        } => {
            if name.trim().is_empty() {
                return Err("Modelica input change requires a non-empty input name".to_owned());
            }
            if !value.is_finite() {
                return Err("Modelica input change value must be finite".to_owned());
            }
            if *correlation_id == 0 {
                return Err("Modelica input change requires a nonzero correlation id".to_owned());
            }
        }
        SessionInputPayload::PortInputWrites {
            writes,
            correlation_id,
        } => {
            if writes.is_empty() {
                return Err("port input write batch must not be empty".to_owned());
            }
            if writes.iter().any(|(name, _)| name.trim().is_empty()) {
                return Err("port input write names must not be empty".to_owned());
            }
            if writes.iter().any(|(_, value)| !value.is_finite()) {
                return Err("port input write values must be finite".to_owned());
            }
            if *correlation_id == 0 {
                return Err("port input writes require a nonzero correlation id".to_owned());
            }
        }
        SessionInputPayload::PortInputTransaction {
            batches,
            correlation_id,
        } => {
            if batches.len() < 2 {
                return Err("port input transaction requires at least two targets".to_owned());
            }
            if batches.len() > lunco_port_core::ports::MAX_PORT_BATCH_TARGETS {
                return Err(format!(
                    "port input transaction exceeds {} targets",
                    lunco_port_core::ports::MAX_PORT_BATCH_TARGETS
                ));
            }
            if batches.iter().any(|batch| batch.writes.is_empty()) {
                return Err(
                    "every port input transaction target requires at least one write".to_owned(),
                );
            }
            if batches
                .iter()
                .any(|batch| batch.writes.len() > MAX_PORT_INPUT_WRITES_PER_TARGET)
            {
                return Err(format!(
                    "port input transaction target exceeds {MAX_PORT_INPUT_WRITES_PER_TARGET} writes"
                ));
            }
            if batches.iter().any(|batch| batch.target.get() == 0) {
                return Err("port input transaction target identities must be nonzero".to_owned());
            }
            if batches
                .windows(2)
                .any(|pair| pair[0].target.get() >= pair[1].target.get())
            {
                return Err(
                    "port input transaction targets must be strictly sorted and unique".to_owned(),
                );
            }
            if batches.iter().any(|batch| {
                batch
                    .writes
                    .iter()
                    .map(|(name, _)| name)
                    .collect::<std::collections::HashSet<_>>()
                    .len()
                    != batch.writes.len()
            }) {
                return Err(
                    "port input transaction port names must be unique per target".to_owned(),
                );
            }
            if batches
                .iter()
                .flat_map(|batch| &batch.writes)
                .any(|(name, _)| name.trim().is_empty())
            {
                return Err("port input transaction write names must not be empty".to_owned());
            }
            if batches
                .iter()
                .flat_map(|batch| &batch.writes)
                .any(|(_, value)| !value.is_finite())
            {
                return Err("port input transaction values must be finite".to_owned());
            }
            if *correlation_id == 0 {
                return Err("port input transaction requires a nonzero correlation id".to_owned());
            }
            if batches.first().map(|batch| batch.target) != Some(target) {
                return Err(
                    "session input target must be the first port transaction target".to_owned(),
                );
            }
        }
        SessionInputPayload::PortInputRelease {
            name,
            correlation_id,
        } => {
            if name.trim().is_empty() {
                return Err("port input release requires a non-empty port name".to_owned());
            }
            if *correlation_id == 0 {
                return Err("port input release requires a nonzero correlation id".to_owned());
            }
        }
        SessionInputPayload::ControlInputRelease { correlation_id } => {
            if *correlation_id == 0 {
                return Err("control input release requires a nonzero correlation id".to_owned());
            }
        }
        SessionInputPayload::ControlInputsReleased => {}
        SessionInputPayload::SourceArtifact { artifact, sha256 } => {
            if artifact.trim().is_empty() {
                return Err("source artifact requires an address".to_owned());
            }
            if sha256.len() != 64 || !sha256.bytes().all(|byte| byte.is_ascii_hexdigit()) {
                return Err("source artifact requires a SHA-256 digest".to_owned());
            }
        }
        SessionInputPayload::ExternalEvent { name, data } => {
            if name.trim().is_empty() {
                return Err("external event requires a name".to_owned());
            }
            if !is_finite_value(data) {
                return Err(format!("external event '{name}' holds a non-finite number"));
            }
        }
    }

    if target.get() == 0 {
        return Err("session input requires a stable nonzero target identity".to_owned());
    }
    if scene_generation == 0 {
        return Err("session input requires a committed scene generation".to_owned());
    }

    match producer {
        SessionInputProducer::ApiTransport { producer_id }
        | SessionInputProducer::DirectCommand { producer_id }
            if producer_id == 0 =>
        {
            return Err("session input producer identity must be nonzero".to_owned());
        }
        SessionInputProducer::PhysicalController { .. } if !allow_physical_frame => {
            return Err(
                "physical controller inputs are admitted at their consuming fixed tick".to_owned(),
            );
        }
        SessionInputProducer::Rhai { route: None, .. } => {
            return Err("Rhai session input requires a classified runtime route".to_owned());
        }
        SessionInputProducer::Rhai {
            route: Some(route),
            actor: None,
            ..
        } if route.scope.owns_scene() => {
            return Err("Twin Rhai session input requires a stable actor identity".to_owned());
        }
        SessionInputProducer::Rhai {
            actor: Some(actor), ..
        } if actor.get() == 0 => {
            return Err("Rhai session input actor identity must be nonzero".to_owned());
        }
        SessionInputProducer::Rhai {
            actor: Some(_),
            producer_id: Some(_),
            ..
        } => {
            return Err("Rhai session input uses its actor identity; omit producer_id".to_owned());
        }
        SessionInputProducer::Rhai {
            actor: None,
            producer_id: None,
            ..
        } => {
            return Err("actorless Rhai session input requires producer_id".to_owned());
        }
        SessionInputProducer::Rhai {
            actor: None,
            producer_id: Some(0),
            ..
        } => {
            return Err(
                "actorless Rhai session input producer identity must be nonzero".to_owned(),
            );
        }
        _ => {}
    }

    match (producer, payload) {
        (
            SessionInputProducer::PhysicalController { .. },
            SessionInputPayload::PhysicalIntentFrame { .. },
        )
        | (
            SessionInputProducer::ApiTransport { .. }
            | SessionInputProducer::DirectCommand { .. }
            | SessionInputProducer::Rhai { .. },
            SessionInputPayload::SimulatedIntentChange { .. }
            | SessionInputPayload::SemanticIntentEdge { .. }
            | SessionInputPayload::RuntimeSpawn { .. },
        )
        | (
            SessionInputProducer::ApiTransport { .. }
            | SessionInputProducer::DirectCommand { .. }
            | SessionInputProducer::Rhai { .. }
            | SessionInputProducer::LocalUser { .. }
            | SessionInputProducer::Network { .. },
            SessionInputPayload::ModelicaInputChange { .. }
            | SessionInputPayload::PortInputWrites { .. }
            | SessionInputPayload::PortInputTransaction { .. },
        )
        | (
            SessionInputProducer::ApiTransport { .. }
            | SessionInputProducer::DirectCommand { .. }
            | SessionInputProducer::Rhai { .. }
            | SessionInputProducer::LocalUser { .. }
            | SessionInputProducer::Network { .. },
            SessionInputPayload::PortInputRelease { .. }
            | SessionInputPayload::ControlInputRelease { .. },
        )
        | (
            SessionInputProducer::RuntimeLifecycle,
            SessionInputPayload::ControlInputsReleased | SessionInputPayload::SourceArtifact { .. },
        )
        | (SessionInputProducer::ExternalSource, SessionInputPayload::ExternalEvent { .. }) => {}
        (SessionInputProducer::ExternalSource, _) => {
            return Err("external source producer requires an external event".to_owned());
        }
        (_, SessionInputPayload::ExternalEvent { .. }) => {
            return Err("external event requires an external source producer".to_owned());
        }
        (SessionInputProducer::PhysicalController { .. }, _) => {
            return Err("physical controller producer requires a physical intent frame".to_owned());
        }
        (_, SessionInputPayload::PhysicalIntentFrame { .. }) => {
            return Err("physical intent frame requires a physical controller producer".to_owned());
        }
        (SessionInputProducer::RuntimeLifecycle, _) => {
            return Err("runtime lifecycle producer requires a lifecycle payload".to_owned());
        }
        (_, SessionInputPayload::SourceArtifact { .. }) => {
            return Err("source artifact requires a runtime lifecycle producer".to_owned());
        }
        (_, SessionInputPayload::ControlInputsReleased) => {
            return Err(
                "control input lifecycle release requires a runtime lifecycle producer".to_owned(),
            );
        }
        (SessionInputProducer::LocalUser { .. } | SessionInputProducer::Network { .. }, _) => {
            return Err(
                "local user session inputs require a Modelica or port input change".to_owned(),
            );
        }
    }

    Ok(())
}

/// Maximum number of typed session inputs that may wait for their fixed-tick
/// commit boundary.
pub const MAX_PENDING_SESSION_INPUTS: usize = 4096;

/// Maximum named writes admitted for one target in a session input.
pub const MAX_PORT_INPUT_WRITES_PER_TARGET: usize = 4096;

/// Admitted input waiting for its effective fixed tick. The serializable
/// record is the replay contract; `origin` carries the live command context to
/// observers that need it while committing this in-process admission.
#[derive(Clone, Debug)]
pub struct PendingSessionInput {
    record: SessionInputRecord,
    origin: Option<lunco_core::CommandOrigin>,
}

impl PendingSessionInput {
    /// Stable record ordered at admission.
    pub fn record(&self) -> &SessionInputRecord {
        &self.record
    }

    /// Classified live command origin, when the input came through Rhai/API.
    pub fn origin(&self) -> Option<lunco_core::CommandOrigin> {
        self.origin
    }
}

/// Shared bounded queue for typed inputs that commit at a fixed simulation
/// tick. All producers use the control-core allocator so their sequence space
/// is shared even when they live in different domain crates.
#[derive(Resource, Debug, Default)]
pub struct PendingSessionInputs {
    pending: VecDeque<PendingSessionInput>,
    /// Runtime spawn identities retained only while their queued inputs wait
    /// for the fixed-tick commit boundary.
    runtime_spawn_roots: std::collections::HashSet<lunco_core::GlobalEntityId>,
}

impl PendingSessionInputs {
    /// Allocate one authoritative runtime-spawn identity, rejecting collisions
    /// reported by the live identity index or queued runtime roots.
    pub fn reserve_runtime_spawn_root_id(
        &self,
        mut is_live_id: impl FnMut(lunco_core::GlobalEntityId) -> bool,
    ) -> Result<lunco_core::GlobalEntityId, String> {
        let candidate = lunco_core::GlobalEntityId::allocate_authoritative();
        let conflicts_with_live = is_live_id(candidate);
        let conflicts_with_pending = self.runtime_spawn_roots.contains(&candidate);
        if candidate.get() == 0 || conflicts_with_live || conflicts_with_pending {
            return Err(format!(
                "runtime spawn identity reservation collided with an existing GlobalEntityId ({candidate})"
            ));
        }
        Ok(candidate)
    }

    /// Admit one input with a stable target, generation, producer, and future
    /// fixed tick. Queue capacity is checked before consuming a sequence.
    ///
    /// A producer that writes the same inputs again before their tick has run
    /// replaces its earlier write. While the clock is held, a script that writes
    /// in every pass therefore keeps one waiting record, not one for each pass.
    #[allow(clippy::too_many_arguments)]
    pub fn admit(
        &mut self,
        order: &mut lunco_control_core::SimulationInputOrderAllocator,
        producer: SessionInputProducer,
        target: lunco_core::GlobalEntityId,
        scene_generation: u64,
        effective_tick: u64,
        payload: SessionInputPayload,
        origin: Option<lunco_core::CommandOrigin>,
    ) -> Result<lunco_control_core::SimulationInputOrder, String> {
        validate_session_input(producer, target, scene_generation, &payload, false)?;
        let replaced = self.pending.iter().position(|input| {
            let earlier = &input.record;
            earlier.effective_tick == effective_tick
                && earlier.producer == producer
                && earlier.target == target
                && earlier.scene_generation == scene_generation
                && payload.replaces(&earlier.payload)
        });
        if replaced.is_none() && self.pending.len() >= MAX_PENDING_SESSION_INPUTS {
            return Err(format!(
                "session input admission queue is full ({MAX_PENDING_SESSION_INPUTS} records)"
            ));
        }

        let runtime_spawn_root = match &payload {
            SessionInputPayload::RuntimeSpawn { spawned_root, .. } => Some(*spawned_root),
            _ => None,
        };
        if let Some(root) = runtime_spawn_root
            && self.runtime_spawn_roots.contains(&root)
        {
            return Err(format!(
                "runtime spawn identity reservation is already pending ({root})"
            ));
        }

        let admission = order.assign_order(scene_generation, effective_tick)?;
        if let Some(index) = replaced {
            self.pending.remove(index);
        }
        if let Some(root) = runtime_spawn_root {
            self.runtime_spawn_roots.insert(root);
        }
        self.pending.push_back(PendingSessionInput {
            record: SessionInputRecord {
                producer,
                target,
                scene_generation,
                effective_tick,
                sequence: admission.sequence,
                payload,
            },
            origin,
        });
        Ok(admission)
    }

    /// Whether the queue has no pending inputs.
    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }

    /// Number of admitted inputs waiting for a fixed-tick commit.
    pub fn len(&self) -> usize {
        self.pending.len()
    }

    /// Pending entries in their current queue order, for owner diagnostics.
    pub fn entries(&self) -> impl Iterator<Item = &PendingSessionInput> {
        self.pending.iter()
    }

    /// Remove admitted writes superseded by a release before their fixed-tick
    /// commit. A cross-target transaction is canceled as one unit so its
    /// participants can never observe only a subset of its writes.
    pub fn cancel_port_input_writes(
        &mut self,
        target: lunco_core::GlobalEntityId,
        port: Option<&str>,
    ) -> Vec<SessionInputRecord> {
        let mut canceled = Vec::new();
        let mut index = 0;
        while index < self.pending.len() {
            let (remove, canceled_record) = {
                let input = &mut self.pending[index];
                let transaction_is_canceled = matches!(
                    &input.record.payload,
                    SessionInputPayload::PortInputTransaction { batches, .. }
                        if batches.iter().any(|batch| {
                            batch.target == target
                                && batch
                                    .writes
                                    .iter()
                                    .any(|(name, _)| port.is_none_or(|port| name == port))
                        })
                );
                if transaction_is_canceled {
                    (true, Some(input.record.clone()))
                } else {
                    let canceled_write_batch = match &input.record.payload {
                        SessionInputPayload::PortInputWrites {
                            writes,
                            correlation_id,
                        } if input.record.target == target => {
                            let removed: Vec<_> = writes
                                .iter()
                                .filter(|(name, _)| port.is_none_or(|port| name == port))
                                .cloned()
                                .collect();
                            (!removed.is_empty()).then_some((removed, *correlation_id))
                        }
                        _ => None,
                    };
                    let canceled_record = canceled_write_batch.map(|(writes, correlation_id)| {
                        let mut record = input.record.clone();
                        record.payload = SessionInputPayload::PortInputWrites {
                            writes,
                            correlation_id,
                        };
                        record
                    });
                    let remove = match &mut input.record.payload {
                        SessionInputPayload::PortInputWrites { writes, .. }
                            if input.record.target == target =>
                        {
                            writes.retain(|(name, _)| !port.is_none_or(|port| name == port));
                            writes.is_empty()
                        }
                        _ => false,
                    };
                    (remove, canceled_record)
                }
            };
            if let Some(record) = canceled_record {
                canceled.push(record);
            }
            if remove {
                self.pending.remove(index);
            } else {
                index += 1;
            }
        }
        canceled
    }

    /// Take inputs whose tick is due, preserving their shared admission order.
    pub fn take_due(&mut self, tick: u64) -> Vec<PendingSessionInput> {
        self.pending
            .make_contiguous()
            .sort_by_key(|input| (input.record.effective_tick, input.record.sequence));
        let ready_count = self
            .pending
            .iter()
            .take_while(|input| input.record.effective_tick <= tick)
            .count();
        let due = self.pending.drain(..ready_count).collect::<Vec<_>>();
        for input in &due {
            if let SessionInputPayload::RuntimeSpawn { spawned_root, .. } = &input.record.payload {
                self.runtime_spawn_roots.remove(spawned_root);
            }
        }
        due
    }

    /// Discard queued inputs when their scene generation is torn down.
    pub fn clear(&mut self) {
        self.pending.clear();
        self.runtime_spawn_roots.clear();
    }
}

/// One admitted input resolved and published at its authoritative fixed tick.
/// The entity is an ephemeral live-world handle; the record keeps the stable id.
#[derive(Event, Clone, Debug)]
pub struct SessionInputCommit {
    record: SessionInputRecord,
    target: Entity,
    targets: Vec<Entity>,
    origin: Option<lunco_core::CommandOrigin>,
}

impl SessionInputCommit {
    /// Stable record admitted for this commit boundary.
    pub fn record(&self) -> &SessionInputRecord {
        &self.record
    }

    /// Target entity resolved from the record's stable `GlobalEntityId`.
    pub fn target(&self) -> Entity {
        self.target
    }

    /// Resolved participants, in the stable-ID order authored by the record.
    pub fn targets(&self) -> &[Entity] {
        &self.targets
    }

    /// Live command origin retained for the owner that consumes this action.
    pub fn origin(&self) -> Option<lunco_core::CommandOrigin> {
        self.origin
    }
}

/// Ordering boundary for session-input commits and later fixed-step producers.
#[derive(SystemSet, Clone, Debug, PartialEq, Eq, Hash)]
pub struct SessionInputCommitSet;

/// Drain due inputs in their shared `(effective_tick, sequence)` order, capture
/// each accepted record, and synchronously publish its typed owner event before
/// the next input or fixed-step producer can run.
pub fn commit_due_session_inputs(world: &mut World) {
    // The fixed cycle also runs with no scene loaded; only an input that is
    // actually waiting needs a tick and a scene generation to commit into.
    if world.resource::<PendingSessionInputs>().is_empty() {
        return;
    }
    let Some(tick) = world
        .get_resource::<lunco_core_runtime::SimTick>()
        .map(|tick| tick.0)
    else {
        world.resource_mut::<PendingSessionInputs>().clear();
        report_session_input_error(
            world,
            "pending session input cannot be committed without SimTick".to_owned(),
        );
        return;
    };
    let Some(scene_generation) = world
        .get_resource::<lunco_core::SceneTransitionCoordinator>()
        .and_then(lunco_core::SceneTransitionCoordinator::completed_generation)
    else {
        world.resource_mut::<PendingSessionInputs>().clear();
        report_session_input_error(
            world,
            "pending session input cannot be committed without a scene generation".to_owned(),
        );
        return;
    };
    let due = world.resource_mut::<PendingSessionInputs>().take_due(tick);
    if due.is_empty() {
        return;
    }

    for input in due {
        let record = input.record().clone();
        if record.effective_tick != tick {
            report_session_input_error(
                world,
                format!(
                    "session input assigned to tick {} missed its commit boundary at tick {tick}",
                    record.effective_tick
                ),
            );
            continue;
        }
        if record.scene_generation != scene_generation {
            report_session_input_error(
                world,
                format!(
                    "session input belongs to scene generation {}, current generation is {scene_generation}",
                    record.scene_generation
                ),
            );
            continue;
        }
        let resolved = world
            .resource::<lunco_core::GlobalEntityIndex>()
            .resolve_unique(&record.target);
        let Ok(target) = resolved else {
            report_session_input_error(
                world,
                format!(
                    "session input target {} resolves to multiple entities",
                    record.target
                ),
            );
            continue;
        };
        let Some(target) = target else {
            report_session_input_error(
                world,
                format!(
                    "session input target {} no longer resolves to its admitted GlobalEntityId",
                    record.target
                ),
            );
            continue;
        };

        let target_ids = match &record.payload {
            SessionInputPayload::PortInputTransaction { batches, .. } => {
                batches.iter().map(|batch| batch.target).collect::<Vec<_>>()
            }
            _ => vec![record.target],
        };
        let mut targets = Vec::with_capacity(target_ids.len());
        let mut targets_resolved = true;
        for target_id in &target_ids {
            let resolved = world
                .resource::<lunco_core::GlobalEntityIndex>()
                .resolve_unique(target_id);
            let Ok(Some(entity)) = resolved else {
                report_session_input_error(
                    world,
                    format!(
                        "session input transaction target {target_id} does not resolve uniquely at commit"
                    ),
                );
                targets_resolved = false;
                break;
            };
            targets.push(entity);
        }
        if !targets_resolved || targets.first().copied() != Some(target) {
            continue;
        }

        if let SessionInputPayload::RuntimeSpawn { active_frame, .. } = &record.payload {
            let resolved = world
                .resource::<lunco_core::GlobalEntityIndex>()
                .resolve_unique(active_frame);
            let Ok(frame) = resolved else {
                report_session_input_error(
                    world,
                    format!(
                        "runtime spawn active frame {} resolves to multiple entities",
                        active_frame
                    ),
                );
                continue;
            };
            if frame.is_none() {
                report_session_input_error(
                    world,
                    format!(
                        "runtime spawn active frame {} no longer resolves to its admitted GlobalEntityId",
                        active_frame
                    ),
                );
                continue;
            }
        }

        let recording_error =
            if let Some(mut stream) = world.get_resource_mut::<SessionInputStream>() {
                if stream.is_recording() {
                    stream.append(record.clone()).err()
                } else {
                    None
                }
            } else {
                None
            };
        if let Some(message) = recording_error {
            world.trigger(lunco_core::RuntimeError {
                name: "session-input-recording".to_owned(),
                message,
            });
            world.flush();
        }

        world.trigger(SessionInputCommit {
            record,
            target,
            targets,
            origin: input.origin(),
        });
        world.flush();
    }
}

/// Publish an admitted reading to telemetry subscribers. Commits run one after
/// another in admission order, so the event keeps that order.
pub(crate) fn publish_external_event(commit: On<SessionInputCommit>, mut commands: Commands) {
    let SessionInputPayload::ExternalEvent { name, data } = &commit.record().payload else {
        return;
    };
    commands.trigger(OrderedTelemetryEvent(TelemetryEvent {
        name: name.clone(),
        source: 0,
        severity: Severity::Info,
        data: data.clone(),
        timestamp: 0.0,
        sim_secs: 0.0,
        sim_tick: 0,
    }));
}

fn report_session_input_error(world: &mut World, message: String) {
    world.trigger(lunco_core::RuntimeError {
        name: "session-input-admission".to_owned(),
        message,
    });
    world.flush();
}

/// Lifecycle of the bounded in-memory session-input capture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SessionInputStreamState {
    /// Capture has not started or was cleared.
    #[default]
    Idle,
    /// Inputs are being appended in admitted fixed-step order.
    Recording,
    /// Capture stopped without losing any admitted records.
    Complete,
    /// Capture stopped because its record contract could no longer be met.
    Failed,
}

/// Bounded append-only capture of admitted whole-session input records.
///
/// This is separate from [`OwnedInputLog`]: the latter is a rolling network
/// buffer of unacknowledged vessel port writes, while this stream retains
/// semantic inputs for recording and replay.
#[derive(Resource, Debug, Default)]
pub struct SessionInputStream {
    state: SessionInputStreamState,
    next_capture_id: u64,
    capture_id: Option<u64>,
    record_limit: usize,
    records: Arc<Vec<SessionInputRecord>>,
    last_order: Option<(u64, u64, u64)>,
    failure: Option<String>,
}

/// Runtime bound applied to one session-input capture.
#[derive(Resource, Clone, Copy, Debug)]
pub struct SessionInputStreamSettings {
    /// Maximum semantic records retained by one capture.
    pub max_records_per_capture: usize,
}

impl Default for SessionInputStreamSettings {
    fn default() -> Self {
        Self {
            max_records_per_capture: crate::MAX_SESSION_INPUT_RECORDS,
        }
    }
}

impl SessionInputStream {
    /// Begin a capture with an explicit record bound. A completed or failed
    /// capture must be cleared before another can begin.
    pub fn begin(&mut self, record_limit: usize) -> Result<(), String> {
        if self.state == SessionInputStreamState::Recording {
            return Err("session input capture is already recording".to_owned());
        }
        if self.state != SessionInputStreamState::Idle {
            return Err("session input capture must be cleared before recording again".to_owned());
        }
        if record_limit == 0 {
            return Err("session input capture record limit must be positive".to_owned());
        }
        if record_limit > crate::MAX_SESSION_INPUT_RECORDS {
            return Err(format!(
                "session input capture record limit exceeds its {} record maximum",
                crate::MAX_SESSION_INPUT_RECORDS
            ));
        }
        let capture_id = self
            .next_capture_id
            .checked_add(1)
            .ok_or_else(|| "session input capture identity exhausted".to_owned())?;
        self.next_capture_id = capture_id;
        self.capture_id = Some(capture_id);
        self.record_limit = record_limit;
        self.last_order = None;
        self.failure = None;
        self.state = SessionInputStreamState::Recording;
        Ok(())
    }

    /// Whether this stream currently accepts admitted inputs.
    pub fn is_recording(&self) -> bool {
        self.state == SessionInputStreamState::Recording
    }

    /// Current capture lifecycle state.
    pub fn state(&self) -> SessionInputStreamState {
        self.state
    }

    /// Monotonic app-local identity of the active or latest capture.
    pub fn capture_id(&self) -> Option<u64> {
        self.capture_id
    }

    /// Retained records in their authoritative admission order.
    pub fn records(&self) -> &[SessionInputRecord] {
        self.records.as_slice()
    }

    /// Share completed capture records with bounded background work.
    ///
    /// The returned `Arc` lets a worker encode or persist the capture without
    /// copying the records on the simulation thread.
    pub fn shared_records(&self) -> Arc<Vec<SessionInputRecord>> {
        Arc::clone(&self.records)
    }

    /// The terminal recording error, when capture failed.
    pub fn failure(&self) -> Option<&str> {
        self.failure.as_deref()
    }

    /// Maximum number of records accepted by the current capture.
    pub fn record_limit(&self) -> usize {
        self.record_limit
    }

    /// Append one record or stop capture visibly if the bounded stream can no
    /// longer retain the authoritative input sequence.
    pub fn append(&mut self, record: SessionInputRecord) -> Result<(), String> {
        if !self.is_recording() {
            return Err("session input capture is not recording".to_owned());
        }

        let order = (
            record.scene_generation,
            record.effective_tick,
            record.sequence,
        );
        let failure = record
            .validate()
            .err()
            .or_else(|| {
                (self.records.len() >= self.record_limit).then(|| {
                    format!(
                        "session input capture reached its {} record limit",
                        self.record_limit
                    )
                })
            })
            .or_else(|| {
                self.last_order
                    .filter(|previous| order <= *previous)
                    .map(|previous| {
                        format!(
                            "session input order must increase; received generation {}, tick {}, sequence {} after {:?}",
                            order.0, order.1, order.2, previous
                        )
                    })
            });

        if let Some(message) = failure {
            self.failure = Some(message.clone());
            self.state = SessionInputStreamState::Failed;
            return Err(message);
        }

        self.last_order = Some(order);
        Arc::make_mut(&mut self.records).push(record);
        Ok(())
    }

    /// Fail an active capture when its input history can no longer be complete.
    pub fn fail(&mut self, message: impl Into<String>) {
        if self.is_recording() {
            let message = message.into();
            self.failure = Some(message);
            self.state = SessionInputStreamState::Failed;
        }
    }

    /// Finish a recording without discarding its records.
    pub fn finish(&mut self) {
        if self.is_recording() {
            self.state = SessionInputStreamState::Complete;
        }
    }

    /// Discard all retained records and return to the idle state.
    pub fn clear(&mut self) -> Result<(), String> {
        if self.is_recording() {
            return Err("active session input capture must be stopped before clearing".to_owned());
        }
        self.state = SessionInputStreamState::Idle;
        self.capture_id = None;
        self.record_limit = 0;
        self.records = Arc::new(Vec::new());
        self.last_order = None;
        self.failure = None;
        Ok(())
    }
}

/// CLIENT-side latest local drive input per owned gid `(throttle, steer)`, captured
/// from committed control receipts. The render-lead
/// (`lead_owned_rover_render`) reads it to visually anticipate the rover's motion —
/// leading the *rendered* pose forward/turning by ~RTT so driving feels responsive
/// even though physics stays 100% host-authoritative (see the visual-prediction
/// design). Purely presentational; never touches the sim. Empty on host/standalone.
#[derive(Resource, Default)]
pub struct LocalDriveInput(pub HashMap<u64, (f64, f64)>);

/// Host-side ordered actions from authenticated controlling sessions.
/// Each action is consumed once. Persistent levels belong exclusively to
/// `PortHolds`; the network queue does not retain a competing latched writer.
///
/// The queue keeps the producer's spacing: an action is due as many host ticks
/// after the previous one as its producer ran between the two, so the host
/// integrates each input for as many steps as the producer's own prediction
/// did. An action that arrives later than that is due at once, and the ones
/// after it keep their spacing from it. [`Self::due`] is the rule.
#[derive(Resource, Default)]
pub struct BufferedClientInputs {
    pub pending: HashMap<u64, std::collections::BTreeMap<u32, InputFrame>>,
    pub applied: HashMap<u64, u32>,
    /// Per target: the producer tick of the last committed action and the host
    /// tick that committed it.
    paces: HashMap<u64, CommittedPace>,
    /// Per target: the earliest waiting sequence and the host tick that first
    /// found it not yet due.
    held: HashMap<u64, (u32, u64)>,
    /// The producer of each target's current stream and its highest admitted `seq`.
    streams: HashMap<u64, (SessionId, u32)>,
    /// Highest `seq` of each producer's ended streams. Control frames travel on an
    /// unordered channel and a producer's counter never restarts, so a frame at or
    /// below this mark was sent under an earlier possession.
    fences: HashMap<(u64, SessionId), u32>,
}

#[derive(Clone, Copy)]
struct CommittedPace {
    producer_tick: u64,
    host_tick: u64,
}

/// Whether `seq` may follow `highest`, the last sequence of the same stream
/// (`0` = none yet). The client and the host admit by this one rule.
pub fn admit_input_sequence(highest: u32, seq: u32) -> Result<(), String> {
    if seq == 0 || seq == u32::MAX {
        return Err("control input sequence must be in 1..u32::MAX".into());
    }
    if highest != 0 && seq > highest && seq - highest > MAX_SEQ_JUMP {
        return Err("control input sequence exceeds the admitted window".into());
    }
    Ok(())
}

/// Number of leading frames that belong to one physical tick. The producer runs
/// all actions of a tick before one physics step, so the host
/// does the same. A frame without a tick (`0`) stands alone.
fn physical_tick_len<'a>(frames: impl IntoIterator<Item = &'a InputFrame>) -> usize {
    let mut frames = frames.into_iter();
    let Some(first) = frames.next() else {
        return 0;
    };
    if first.tick == 0 {
        return 1;
    }
    1 + frames
        .take_while(|frame| frame.tick == first.tick && frame.producer == first.producer)
        .count()
}

impl BufferedClientInputs {
    /// Bound each vessel's queue without skipping authoritative input actions.
    pub const MAX_PENDING_PER_TARGET: usize = 256;
    /// Waiting actions one target keeps between fixed ticks. Arrival jitter
    /// stays below it; a host that ticks slower than its producer exceeds it and
    /// consumes the excess in the same tick, so control lag stays at this bound.
    pub const MAX_WAITING_PER_TARGET: usize = 12;
    /// Host ticks an action may wait for its producer's spacing. It is also
    /// the delay a stream settles at: every action that arrives later than the
    /// ones before moves the following ones back, up to this many ticks behind
    /// their arrival, and from then on arrival times that differ by less are
    /// absorbed. A producer whose tick moved on without steps of its own (it
    /// adopted the host's tick) is not waited for longer either.
    pub const MAX_HOLD_TICKS: u64 = 3;

    /// Waiting actions of one target.
    pub fn waiting(&self, gid: u64) -> usize {
        self.pending.get(&gid).map_or(0, |pending| pending.len())
    }

    pub fn push(&mut self, gid: u64, frame: InputFrame) -> Result<(), String> {
        if self
            .streams
            .get(&gid)
            .is_some_and(|&(producer, _)| producer != frame.producer)
        {
            self.end_stream(gid);
        }
        if self
            .fences
            .get(&(gid, frame.producer))
            .is_some_and(|&fence| frame.seq <= fence)
        {
            return Err("network input belongs to an earlier possession".into());
        }
        let cursor = self.cursor(gid);
        if frame.seq <= cursor {
            return Err("network input sequence has already committed".into());
        }
        let pending = self.pending.entry(gid).or_default();
        let highest = pending
            .keys()
            .next_back()
            .copied()
            .unwrap_or(cursor)
            .max(cursor);
        admit_input_sequence(highest, frame.seq)?;
        if pending.contains_key(&frame.seq) {
            return Err("network input sequence is already pending".into());
        }
        if pending.len() >= Self::MAX_PENDING_PER_TARGET {
            return Err("network input queue is full".into());
        }
        let stream = self.streams.entry(gid).or_insert((frame.producer, 0));
        stream.1 = stream.1.max(frame.seq);
        pending.insert(frame.seq, frame);
        Ok(())
    }

    pub fn cursor(&self, gid: u64) -> u32 {
        self.applied.get(&gid).copied().unwrap_or(0)
    }

    /// Inspect the actions of the earliest physical tick without consuming them
    /// before owner commit.
    pub fn peek_for_tick(&self, gid: u64) -> Vec<InputFrame> {
        let Some(pending) = self.pending.get(&gid) else {
            return Vec::new();
        };
        let count = physical_tick_len(pending.values());
        pending.values().take(count).cloned().collect()
    }

    /// Whether the earliest waiting producer tick of `gid` is due at host tick
    /// `now`: the first action of a stream and an action without a tick at
    /// once, a later one when the host has run as many ticks since the
    /// previous action as its producer had, or after
    /// [`Self::MAX_HOLD_TICKS`] of waiting.
    pub fn due(&mut self, gid: u64, now: u64) -> bool {
        let Some((&seq, frame)) = self
            .pending
            .get(&gid)
            .and_then(|pending| pending.first_key_value())
        else {
            return false;
        };
        let Some(pace) = self.paces.get(&gid) else {
            return true;
        };
        if frame.tick <= pace.producer_tick {
            return true;
        }
        if now
            >= pace
                .host_tick
                .saturating_add(frame.tick - pace.producer_tick)
        {
            return true;
        }
        let since = match self.held.get(&gid) {
            Some(&(held, since)) if held == seq => since,
            _ => {
                self.held.insert(gid, (seq, now));
                now
            }
        };
        now.saturating_sub(since) >= Self::MAX_HOLD_TICKS
    }

    /// Advance only the successfully applied ordered prefix. `now` is the host
    /// tick whose step integrates the action first.
    pub fn commit(&mut self, gid: u64, seq: u32, now: u64) -> Result<(), String> {
        let pending = self
            .pending
            .get_mut(&gid)
            .ok_or("network input queue is missing")?;
        if pending.first_key_value().map(|(&first, _)| first) != Some(seq) {
            return Err("network input commit is not the earliest pending sequence".into());
        }
        let producer_tick = pending.remove(&seq).map_or(0, |frame| frame.tick);
        if pending.is_empty() {
            self.pending.remove(&gid);
        }
        self.applied.insert(gid, seq);
        self.held.remove(&gid);
        if producer_tick != 0 {
            self.paces.insert(
                gid,
                CommittedPace {
                    producer_tick,
                    host_tick: now,
                },
            );
        }
        Ok(())
    }

    /// End the stream of an endpoint that was deleted or changed hands: drop its
    /// waiting actions and refuse its late ones.
    pub fn end_stream(&mut self, gid: u64) {
        self.pending.remove(&gid);
        self.applied.remove(&gid);
        self.paces.remove(&gid);
        self.held.remove(&gid);
        if let Some((producer, highest)) = self.streams.remove(&gid) {
            let fence = self.fences.entry((gid, producer)).or_default();
            *fence = (*fence).max(highest);
        }
    }

    /// End the stream unless `owner` produces it.
    pub fn end_stream_unless_owned(&mut self, gid: u64, owner: Option<SessionId>) {
        if self
            .streams
            .get(&gid)
            .is_some_and(|&(producer, _)| Some(producer) != owner)
        {
            self.end_stream(gid);
        }
    }

    /// Targets with a current stream.
    pub fn stream_gids(&self) -> Vec<u64> {
        self.streams.keys().copied().collect()
    }

    /// Forget a disconnected session. Its id is never assigned again.
    pub fn forget_session(&mut self, session: SessionId) {
        for gid in self.stream_gids() {
            if self.streams[&gid].0 == session {
                self.end_stream(gid);
            }
        }
        self.fences.retain(|&(_, producer), _| producer != session);
    }

    /// Drop everything at a scene boundary, where producers restart their counters.
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// One gid's ack watermark **and the owner it belongs to**.
///
/// The owner is what makes the watermark meaningful: an input `seq` stream is
/// per-(vessel, owning peer), and a new owner restarts its stream at 1. See
/// [`AppliedInputSeq`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AppliedSlot {
    /// Session whose `seq` stream this watermark tracks (`None` = unowned).
    pub owner: Option<SessionId>,
    /// Highest `seq` from that owner the host has actually **integrated** (0 = none).
    pub seq: u32,
    /// The host tick whose physics step first integrated `seq` (0 = no step has
    /// run since `seq` was recorded).
    pub first_step: u64,
}

/// Largest forward `seq` jump the host will accept in one step.
///
/// The owning client emits one `seq` per fixed tick and the host acks what it
/// integrates, so a legitimate gap is a handful of ticks (bounded by the input
/// jitter buffer's skip-ahead cap). A larger jump is either garbage or hostile —
/// e.g. a single `SetPorts { seq: u32::MAX }`, which under the old "watermark =
/// max(seq)" rule permanently poisoned the gid for *every* future owner (no later
/// seq could ever exceed it, so no ack was ever new again and the owning client's
/// reconcile early-returned forever). Out-of-window jumps are dropped, not clamped:
/// clamping would still advance the watermark past inputs the host never ran.
pub const MAX_SEQ_JUMP: u32 = 1024;

/// Host-side record of the highest input `seq` **integrated** per gid, together
/// with the owner that `seq` belongs to. Stamped into each snapshot's
/// `last_input_seq` so the owning client knows how far the authoritative sim has
/// consumed its inputs (the reconcile ack). Empty on client/standalone.
///
/// **Two invariants this type exists to enforce** (both were violated by the bare
/// `HashMap<u64, u32>` + `*slot = max(*slot, cmd.seq)` it replaces):
///
/// 1. **The watermark is per (gid, owner), and resets on re-possession.** Client A
///    drives rover R to `seq = 5000` and releases; client B possesses R and its
///    `seq` restarts at 1. A gid-only watermark keeps stamping 5000 into every
///    snapshot, so B's `reconcile_owned_prediction` records `last_reconciled =
///    5000`, finds no prediction at that seq, and early-returns on every later ack
///    (all `≤ 5000`) — **B's prediction is never reconciled again, ever**. Slots
///    therefore carry their owner and zero when it changes ([`Self::record`] and
///    [`Self::sync_owners`], the latter catching claim/release/disconnect even
///    before the new owner's first input arrives).
/// 2. **The watermark only moves for a plausible `seq`** ([`MAX_SEQ_JUMP`]).
///
/// Slots are also pruned with the rest of the replication state
/// ([`Self::retain_gids`]) so a long-lived host doesn't leak one per despawned gid.
#[derive(Resource, Default)]
pub struct AppliedInputSeq {
    slots: HashMap<u64, AppliedSlot>,
}

impl AppliedInputSeq {
    /// The ack to stamp into a snapshot for `gid` (0 = nothing integrated yet).
    pub fn ack(&self, gid: u64) -> u32 {
        self.slots.get(&gid).map_or(0, |s| s.seq)
    }

    /// The full slot (owner + seq), for tests/diagnostics.
    pub fn slot(&self, gid: u64) -> AppliedSlot {
        self.slots.get(&gid).copied().unwrap_or_default()
    }

    /// Record that the host **integrated** input `seq` for `gid`, sent by `owner`.
    ///
    /// Resets the watermark when the owner changed (invariant 1) and ignores an
    /// implausible forward jump (invariant 2). `seq == 0` means "no input stream"
    /// (host-local / API drives) and only (re)binds the owner.
    pub fn record(&mut self, gid: u64, owner: Option<SessionId>, seq: u32) {
        let slot = self.slots.entry(gid).or_default();
        if slot.owner != owner {
            *slot = AppliedSlot {
                owner,
                seq: 0,
                first_step: 0,
            };
        }
        // The FIRST seq of a stream is the baseline and is taken as given: a client's
        // `seq` counter is per (vessel, client) and does NOT restart when the vessel
        // changes hands, so a peer that re-possesses a rover it drove earlier resumes
        // at (say) 5001 against a freshly-zeroed slot. Windowing that first sample
        // would refuse its every input for the rest of the session — the very bug
        // this whole mechanism exists to prevent, reintroduced from the other side.
        // Thereafter the window applies, so a wild `seq` cannot vault the watermark
        // out of reach. A hostile FIRST seq (e.g. `u32::MAX`) can only strand the
        // sender's own prediction on the vessel it possesses, and is cleared the
        // moment the vessel changes hands.
        if (slot.seq == 0 || (seq > slot.seq && seq - slot.seq <= MAX_SEQ_JUMP)) && seq > slot.seq {
            slot.seq = seq;
            slot.first_step = 0;
        }
    }

    /// Mark every recorded input that no step has integrated yet as first
    /// integrated by the step of `tick`. Called once per fixed tick after the
    /// physics step.
    pub fn stamp_integrated(&mut self, tick: u64) {
        for slot in self.slots.values_mut() {
            if slot.seq != 0 && slot.first_step == 0 {
                slot.first_step = tick;
            }
        }
    }

    /// How many physics steps, up to and including the step of `tick`, have
    /// integrated the acknowledged input of `gid` (0 = none yet). The owning
    /// client compares a snapshot with its own prediction the same number of
    /// steps after it integrated that input.
    pub fn input_steps(&self, gid: u64, tick: u64) -> u32 {
        self.slots
            .get(&gid)
            .filter(|slot| slot.first_step != 0 && tick >= slot.first_step)
            .map_or(0, |slot| {
                u32::try_from(tick - slot.first_step + 1).unwrap_or(u32::MAX)
            })
    }

    /// Re-key every slot against the authoritative ownership table, zeroing the
    /// watermark of any gid whose owner changed. This is the half of invariant 1
    /// that `record` alone cannot cover: between A's release and B's first input
    /// the host would otherwise keep stamping A's stale `seq` into snapshots, and
    /// B latches it as `last_reconciled` the moment it starts predicting.
    pub fn sync_owners(&mut self, registry: &SessionRegistry) {
        for (&gid, slot) in self.slots.iter_mut() {
            let owner = registry.owner_of(gid);
            if slot.owner != owner {
                *slot = AppliedSlot {
                    owner,
                    seq: 0,
                    first_step: 0,
                };
            }
        }
    }

    /// Drop the slot for one gid (despawn).
    pub fn clear_gid(&mut self, gid: u64) {
        self.slots.remove(&gid);
    }

    /// Keep only the slots whose gid passes `keep` — the prune that runs alongside
    /// the snapshot diff-cache so the map tracks the live set.
    pub fn retain_gids(&mut self, keep: impl Fn(u64) -> bool) {
        self.slots.retain(|&gid, _| keep(gid));
    }

    /// Number of live slots (prune/leak assertions).
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    /// Whether any gid has a watermark.
    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }
}

/// What a command demands of its caller. The default is a **fully open
/// sandbox**: any authenticated session (Observer floor) may issue it with no
/// ownership requirement. Tightening a command for RBAC is a matter of changing
/// its policy — the [`authorize`] gate, the [`AuthorityRole`] lattice, and the
/// command handlers never change.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CommandPolicy {
    /// Minimum role on the [`AuthorityRole`] lattice the caller must satisfy.
    pub min_role: AuthorityRole,
    /// Whether the caller must **own** the command's target entity. When `true`,
    /// control of a *non-owned* target additionally demands the elevated
    /// `Operator` role (and is then rejected by the ownership check anyway).
    pub ownership_gated: bool,
}

impl Default for CommandPolicy {
    fn default() -> Self {
        Self::OPEN
    }
}

impl CommandPolicy {
    /// Open sandbox: any authenticated session, no ownership requirement.
    pub const OPEN: Self = Self {
        min_role: AuthorityRole::Observer,
        ownership_gated: false,
    };
    /// Ownership-gated control (e.g. `SetPorts`): the owner may act at the
    /// Observer floor; a non-owner is rejected.
    pub const OWNED_CONTROL: Self = Self {
        min_role: AuthorityRole::Observer,
        ownership_gated: true,
    };
}

/// Well-known capability keys for authorization gates that aren't a single
/// reflected command but still want one policy substrate.
///
/// They are resolved through the same [`CommandPolicyRegistry`] as real commands
/// (keyed by these strings), so an operator tightens one exactly as they would
/// tighten any command. Absent from the registry by default →
/// [`CommandPolicy::OPEN`], so every authenticated peer passes.
pub mod capability {
    /// Apply an inbound **journal edit** (an authored document change on the
    /// journal plane) to the host's authoritative history. Gates *who may edit
    /// the shared scene/model*, resolved through [`CommandPolicyRegistry`] like
    /// any command. Absent from the default registry → [`CommandPolicy::OPEN`]
    /// (open-sandbox: any authenticated peer may edit). A deployment tightens
    /// collaborative editing to, e.g., `Operator` via
    /// [`CommandPolicyRegistry::set_override`]
    /// (`"JournalEdit"`) — read-only viewers then can't mutate shared content.
    pub const JOURNAL_EDIT: &str = "JournalEdit";
    /// Ingest an inbound **asset offer** (a client-imported asset written into
    /// the host's shared twin, then redistributed to every peer). The content-
    /// plane sibling of [`JOURNAL_EDIT`]: gates *who may contribute bytes to
    /// the shared scenario*, resolved through [`CommandPolicyRegistry`] like
    /// any command. Absent from the default registry →
    /// [`CommandPolicy::OPEN`] (open-sandbox: any authenticated peer may
    /// import); tighten via
    /// [`CommandPolicyRegistry::set_override`]
    /// (`"AssetOffer"`).
    pub const ASSET_OFFER: &str = "AssetOffer";
    /// A remote session wants to control an endpoint that has no authored controls
    /// (`Controls` scope): a model or a machine rather than a vehicle. Only the
    /// scripted rule ([`super::AUTHORIZE_HOOK`]) is asked.
    pub const CONTROL_ANYTHING: &str = "ControlAnything";
    /// A remote session writes an input port that the authored controls of the
    /// endpoint do not name. Only the scripted rule is asked.
    pub const WRITE_ANY_PORT: &str = "WriteAnyPort";
}

/// The [`lunco_hooks`] id of the optional **scripted authorization** hook.
///
/// When a hook is registered under this id, [`authorize`] consults it *after* the
/// built-in role+ownership decision — but only on the ALLOW path, and only to
/// **further restrict** (defense in depth): the final decision is `built-in AND
/// hook`. This makes RBAC policy authorable in rhai/Python ("policy→rhai") for
/// custom rules — per-capability allowlists, rate/time gates — without ever
/// weakening the compiled floor. The hook receives a map
/// `{ session, capability, target, owns_target, role }` and returns a bool
/// (`true` = allow). It fails **closed**: a missing bool or a fault denies (a
/// registered-but-broken security policy must not silently wave requests through).
/// Absent hook ⇒ behaviour is byte-for-byte the pre-hook gate.
pub const AUTHORIZE_HOOK: &str = "rbac.authorize";

lunco_hooks::declare_hook! {
    id: AUTHORIZE_HOOK,
    owner: "lunco-core-session",
    description: "Further restrict an already admitted command without weakening the compiled RBAC floor.",
    signature: [ctx: Map],
    output: Bool,
    deterministic: false,
    required: false,
    installable: true,
}

/// The [`lunco_hooks`] id of the **control-authority takeover** policy (spec 034).
///
/// When one actor tries to claim an endpoint **another session already owns**, the
/// generic authority transition (`SessionRegistry::claim` is `Exclusive` by
/// default and would refuse) asks this hook whether the takeover is allowed. The
/// rule — e.g. "a human may take an endpoint from an autopilot (`AiAgent`), but an
/// autopilot may not take one a human holds" — is authored in **rhai**, not Rust,
/// so a deployment tunes it without recompiling (`policy→rhai`). The hook receives a map
/// `{ taker, taker_role, owner, owner_role, target }` and returns a bool (`true` =
/// the taker may steal, so the prior owner is released first). It fails **closed**:
/// absent hook or a non-bool/faulting policy ⇒ no takeover (the vessel stays with
/// its current owner). See [`may_take_control`].
pub const CONTROL_AUTHORITY_HOOK: &str = "control.authority.take";

lunco_hooks::declare_hook! {
    id: CONTROL_AUTHORITY_HOOK,
    owner: "lunco-core-session",
    description: "Decide whether a session may take an entity from another session.",
    signature: [ctx: Map],
    output: Bool,
    deterministic: false,
    required: false,
    installable: true,
}

/// Hook id for the authored dataset provisioning view. The engine supplies
/// typed scope and lifecycle facts; Rhai
/// returns the visible state, rows, and semantic actions. The policy never
/// authorises network traffic itself.
pub const DATASET_PROVISION_HOOK: &str = "assets.provision";

lunco_hooks::declare_hook! {
    id: DATASET_PROVISION_HOOK,
    owner: "lunco-core-session",
    description: "Author the typed provisioning progress view and actions for declared datasets.",
    signature: [ctx: Map],
    output: Map,
    deterministic: false,
    required: false,
    installable: true,
}

/// Which entities the **control path is currently down** to: commands issued now
/// would not reach them.
///
/// Generic on purpose, and the name says only what is true: *the path is down*. It
/// is NOT a comms concept and there is no comms vocabulary here (doc 49 §1) — a
/// radio blackout, a jammer, a dead receiver, a severed harness or an OBC fault all
/// mean the same thing to a command, and `lunco-core` cannot depend on
/// `lunco-celestial` to learn about any of them anyway.
///
/// **The core never decides this.** Nothing in Rust concludes "no link ⇒ no
/// control": that is a mission's call, and a store-and-forward or delayed-command
/// mission would disagree. Whoever knows the domain sets it — the Space School
/// scenario reads real `LinkState` via `can_reach` and calls [`SetControlPath`],
/// which is exactly doc 49's split (kernel = geometry, script = meaning) applied one
/// layer up.
///
/// Read into the [`AUTHORIZE_HOOK`] ctx as `target_control_path_down`, so an
/// authored policy can refuse commands to an unreachable vessel. Keyed by
/// [`lunco_core::GlobalEntityId`] (raw), like [`SessionRegistry`] — a gid outlives the
/// `Entity` and is what the gate already speaks.
///
/// The verb that writes it is `SetControlPath`, in `lunco-controller` (beside
/// `drive_from_bindings`, the path it gates): the `#[Command]` macro expands to
/// `lunco_core::…` paths, so a command cannot be declared inside this crate.
#[derive(Resource, Debug, Clone, Default)]
pub struct ControlPathRegistry {
    down: std::collections::HashSet<u64>,
}

impl ControlPathRegistry {
    /// Mark the control path to `gid` down (`true`) or restored (`false`).
    pub fn set(&mut self, gid: u64, down: bool) {
        if down {
            self.down.insert(gid);
        } else {
            self.down.remove(&gid);
        }
    }

    /// Is the control path to `gid` down? Unknown ⇒ `false`: a vessel nobody has
    /// said anything about is reachable, so this resource existing changes nothing
    /// until a mission uses it.
    pub fn is_down(&self, gid: u64) -> bool {
        self.down.contains(&gid)
    }

    /// Forget every blackout — e.g. on scene teardown, so a stale one cannot
    /// silently disable a vessel in the next scene.
    pub fn clear(&mut self) {
        self.down.clear();
    }
}

/// Per-command authorization policy, resolved by [`authorize`].
///
/// The registry is the single seam through which RBAC is introduced later
/// **without touching the gate**:
/// - `base` is the compile-time policy a command declares. Today it carries only
///   the MVP ownership-gated control commands; in future the `#[Command]` derive
///   (CQ-705) will populate it so policy lives on the type, not a stringly-typed
///   match here.
/// - `overrides` is the deployment-level knob, consulted *before* `base`, so an
///   operator can lock a specific server down (or open it up) at runtime without
///   recompiling any command. Empty by default = open sandbox.
///
/// A command absent from both resolves to [`CommandPolicy::OPEN`], so the current
/// "everything works by default" behavior is preserved exactly.
#[derive(Resource, Debug, Clone)]
pub struct CommandPolicyRegistry {
    base: HashMap<&'static str, CommandPolicy>,
    client_requests: HashSet<&'static str>,
    overrides: HashMap<String, CommandPolicy>,
}

impl Default for CommandPolicyRegistry {
    fn default() -> Self {
        let mut base = HashMap::new();
        // MVP policy, preserved: direct-control commands require ownership of
        // their target (G4). Everything else stays OPEN.
        base.insert("SetPorts", CommandPolicy::OWNED_CONTROL);
        Self {
            base,
            client_requests: HashSet::from([
                "AcquireControl",
                "ReleaseControlSource",
                "ClaimControl",
                "ReleaseControlClaim",
                "AskHost",
                "SignIn",
                "SignOut",
                "ReplaceRuntimeObjects",
            ]),
            overrides: HashMap::new(),
        }
    }
}

impl CommandPolicyRegistry {
    /// Effective policy for a command type: `overrides` → `base` → [`CommandPolicy::OPEN`].
    pub fn policy_for(&self, type_name: &str) -> CommandPolicy {
        if let Some(p) = self.overrides.get(type_name) {
            return *p;
        }
        self.base.get(type_name).copied().unwrap_or_default()
    }

    /// Whether a program on a client may send a command for the user it serves:
    /// it asks the host, which decides, or it draws on this computer only.
    pub fn serves_client_user(&self, type_name: &str) -> bool {
        self.client_requests.contains(type_name)
    }

    /// Declare a command's compile-time policy (the future `#[Command]`-derive seam).
    ///
    // TODO(rbac step 4 / CQ-705): drive this from a `#[command(min_role = ..,
    // ownership_gated)]` attribute in `lunco-command-macro` so policy lives on the
    // command type and auto-populates `base` at startup, instead of being set here
    // by hand. This `register()` entry point is the hook the derive will call.
    pub fn register(&mut self, type_name: &'static str, policy: CommandPolicy) {
        self.base.insert(type_name, policy);
    }

    /// Deployment knob: tighten or loosen a command at runtime without recompiling.
    pub fn set_override(&mut self, type_name: impl Into<String>, policy: CommandPolicy) {
        self.overrides.insert(type_name.into(), policy);
    }

    /// Drop a runtime override, falling back to the command's declared policy.
    pub fn clear_override(&mut self, type_name: &str) {
        self.overrides.remove(type_name);
    }
}

/// The single authority gate. Given the `origin` session of a command, the
/// command's short type name, and the target entity's [`lunco_core::GlobalEntityId`]
/// (raw), decide whether the host applies it.
///
/// Policy is **data**, resolved from [`CommandPolicyRegistry`] — this function
/// encodes only the *mechanism* (role lattice + ownership), never the per-command
/// policy. By default every command resolves to [`CommandPolicy::OPEN`], so an
/// authenticated session may do anything; RBAC is introduced by registering or
/// overriding policies, not by editing this gate.
///
/// Single-player never reaches here (capture no-ops under `Standalone`).
pub fn authorize(
    hooks: &lunco_hooks::HookRegistry,
    reg: &SessionRegistry,
    rbac: &SessionRbac,
    policies: &CommandPolicyRegistry,
    paths: &ControlPathRegistry,
    origin: SessionId,
    type_name: &str,
    target_gid: Option<u64>,
) -> Result<(), Reject> {
    let policy = policies.policy_for(type_name);
    let owns_target = target_gid.is_some_and(|gid| reg.owns(origin, gid));

    // Role requirement. Ownership-gated control of a *non-owned* target demands
    // the elevated Operator role (then rejected by the ownership check below); an
    // owner needs only the command's declared `min_role`. This keeps a legitimate
    // owner that connected as Observer (and never sent an `UpdateProfile`) able to
    // control what it owns.
    let required_role = if policy.ownership_gated && !owns_target {
        AuthorityRole::Operator
    } else {
        policy.min_role
    };

    if !rbac.is_authorized(origin, required_role) {
        return Err(Reject::InvalidOp(format!(
            "session {origin} is not authorized: lacks role {required_role:?}"
        )));
    }

    // Ownership gate. Commands that aren't ownership-gated pass at the role floor
    // above — their arbitration (if any) happens in the handler (e.g.
    // [`SessionRegistry::claim`]).
    let baseline: Result<(), Reject> = if policy.ownership_gated {
        match target_gid {
            Some(gid) if reg.owns(origin, gid) => Ok(()),
            Some(_) => Err(Reject::InvalidOp(format!(
                "session {origin} is not authorized to {type_name} that entity"
            ))),
            None => Err(Reject::InvalidOp(format!("{type_name} has no target"))),
        }
    } else {
        Ok(())
    };
    baseline?;

    // The compiled floor allowed this. If a scripted authorization policy is
    // registered ([`AUTHORIZE_HOOK`], "policy→rhai"), it may FURTHER restrict —
    // never grant. Absent hook ⇒ no-op (identical to the pre-hook gate).
    authorize_policy(
        hooks,
        rbac,
        paths,
        origin,
        type_name,
        target_gid,
        owns_target,
    )
}

/// Consult the optional scripted authorization hook ([`AUTHORIZE_HOOK`]) ALONE,
/// without the role/ownership floor [`authorize`] applies first.
///
/// **Why this is public and separate.** The floor is a *wire* concern: it decides
/// whether a remote session may touch a vessel it may not own. The LOCAL keyboard
/// path has deliberately looser rules — `drive_from_bindings` drives an unpossessed
/// vessel (owner `None`), and the free avatar self-drives an entity with no gid at
/// all — so putting the full [`authorize`] on it would deny both and break ordinary
/// local play. What the local path *must* respect is the authored POLICY, so that a
/// rule like "refuse tele-op while the control path is down" binds every command
/// route rather than only the ones that happen to cross the network.
///
/// Only reached once any applicable floor has allowed, so the hook can only tighten.
/// Fails **closed** (a registered hook that faults or returns a non-bool denies).
pub fn authorize_policy(
    hooks: &lunco_hooks::HookRegistry,
    rbac: &SessionRbac,
    paths: &ControlPathRegistry,
    origin: SessionId,
    type_name: &str,
    target_gid: Option<u64>,
    owns_target: bool,
) -> Result<(), Reject> {
    use lunco_hooks::HookValue;
    let role = rbac
        .sessions
        .get(&origin.0)
        .map(|s| format!("{:?}", s.role))
        .unwrap_or_else(|| "None".to_string());
    let ctx = HookValue::map([
        ("session", HookValue::Int(origin.0 as i64)),
        ("capability", HookValue::str(type_name)),
        (
            "target",
            HookValue::Int(target_gid.map(|g| g as i64).unwrap_or(-1)),
        ),
        ("owns_target", HookValue::Bool(owns_target)),
        ("role", HookValue::str(role)),
        // Precomputed FACT, not a lookup the policy could do itself: the hook engine
        // is a bare `Engine::new()` with no world bridge (no `find`/`query`), which
        // is what keeps policies pure and deterministic. So a fact a policy needs
        // must arrive in the ctx — the same reason `link.rs` passes `terrain_blocked`
        // in rather than letting the verdict march the terrain itself.
        (
            "target_control_path_down",
            HookValue::Bool(target_gid.is_some_and(|g| paths.is_down(g))),
        ),
    ]);
    match hooks.invoke_unclassified(AUTHORIZE_HOOK, &[ctx]) {
        // No hook registered → unchanged behaviour.
        None => Ok(()),
        // Hook allowed.
        Some(Ok(v)) if v.as_bool() == Some(true) => Ok(()),
        // Hook denied (or returned a non-bool → fail closed).
        Some(Ok(_)) => Err(Reject::InvalidOp(format!(
            "session {origin} denied {type_name} by authorization policy"
        ))),
        // Hook faulted → fail closed (a broken security policy must not pass).
        Some(Err(e)) => Err(Reject::InvalidOp(format!(
            "session {origin} denied {type_name}: authorization policy error: {e}"
        ))),
    }
}

/// **The** answer to "may `session` take control of `gid` right now?" — the single
/// predicate a control-authority transition must ask before it mutates authority.
///
/// It is [`SessionRegistry::may_possess`] (free, or already ours, or `LastWins`) OR an
/// authored takeover of a *different* session's vessel via [`may_take_control`]. Both
/// halves are the rule; either alone is not.
///
/// The generic claim transition asks this predicate before claiming an endpoint. A
/// higher-level command such as `AcquireControl` composes that transition with its
/// local `ControlLink` and camera transaction, so a policy-approved takeover cannot
/// leave those state changes in disagreement.
///
/// Deliberately permissive on an *unknown* vessel (no owner recorded): a client's table is
/// a replicated copy that can lag its own claim, and single-player's is empty until the
/// possession command commits it. Refusing there would block the local bind waiting for
/// a round trip.
pub fn may_control(
    hooks: &lunco_hooks::HookRegistry,
    registry: &SessionRegistry,
    rbac: &SessionRbac,
    session: SessionId,
    gid: u64,
) -> bool {
    if registry.may_possess(session, gid) {
        return true;
    }
    match registry.owner_of(gid) {
        Some(owner) => may_take_control(hooks, rbac, session, owner, gid),
        None => true,
    }
}

/// Ask the rhai control-authority policy ([`CONTROL_AUTHORITY_HOOK`]) whether
/// `taker` may take a vessel currently owned by `owner`. Used by the possession
/// path when the vessel is owned by a *different* session, so the built-in
/// `Exclusive` refusal can be overridden by an authored takeover rule (spec 034).
///
/// The decision is entirely the rhai policy's — this only marshals the context and
/// **fails closed**: with no hook registered, or a policy that faults or returns a
/// non-bool, it returns `false` (no takeover; the current owner keeps the vessel).
pub fn may_take_control(
    hooks: &lunco_hooks::HookRegistry,
    rbac: &SessionRbac,
    taker: SessionId,
    owner: SessionId,
    target_gid: u64,
) -> bool {
    use lunco_hooks::HookValue;
    let role_of = |s: SessionId| {
        rbac.sessions
            .get(&s.0)
            .map(|u| format!("{:?}", u.role))
            .unwrap_or_else(|| "None".to_string())
    };
    let ctx = HookValue::map([
        ("taker", HookValue::Int(taker.0 as i64)),
        ("taker_role", HookValue::str(role_of(taker))),
        ("owner", HookValue::Int(owner.0 as i64)),
        ("owner_role", HookValue::str(role_of(owner))),
        ("target", HookValue::Int(target_gid as i64)),
    ]);
    matches!(
        hooks.invoke_unclassified(CONTROL_AUTHORITY_HOOK, &[ctx]),
        Some(Ok(v)) if v.as_bool() == Some(true)
    )
}

#[cfg(test)]
mod tests {
    fn control_frame(seq: u32, writes: Vec<(String, f64)>) -> super::InputFrame {
        super::InputFrame {
            seq,
            tick: u64::from(seq),
            producer: A,
            action: super::PortControlAction::Writes(writes.clone()),
            control_levels: writes,
        }
    }

    use super::*;
    use lunco_command_contracts::SessionId;

    const A: SessionId = SessionId(1);
    const B: SessionId = SessionId(2);
    const R1: u64 = 0xA1;
    const R2: u64 = 0xB2;

    // ── The control-path fact and the policy that reads it ───────────────────

    /// A stand-in for an authored `sim/scenarios/teleop_policy.rhai`
    /// (authored in that TWIN, not this repo): refuse `SetPorts` to a vessel whose
    /// control path is down, exempt autonomy, allow everything else.
    struct TeleopPolicy;
    impl lunco_hooks::ScriptHook for TeleopPolicy {
        fn invoke(&self, invocation: &lunco_hooks::HookInvocation<'_>) -> lunco_hooks::HookResult {
            let ctx = invocation
                .args
                .first()
                .cloned()
                .unwrap_or(lunco_hooks::HookValue::Unit);
            let get = |k: &str| ctx.get(k).cloned().unwrap_or(lunco_hooks::HookValue::Unit);
            if get("capability").as_str() != Some("SetPorts") {
                return Ok(lunco_hooks::HookValue::Bool(true));
            }
            if get("role").as_str() == Some("AiAgent") {
                return Ok(lunco_hooks::HookValue::Bool(true));
            }
            let down = get("target_control_path_down").as_bool().unwrap_or(false);
            Ok(lunco_hooks::HookValue::Bool(!down))
        }
    }

    /// `may_control` is the shared predicate the authority transition asks, so it
    /// must agree with `may_possess` on the easy cases and additionally honour takeover.
    ///
    /// The regression it guards is that an authority decision and a local bind could
    /// disagree about a policy-approved takeover, leaving a claimed vessel without a
    /// camera or semantic controller.
    #[test]
    fn may_control_allows_a_policy_approved_takeover() {
        let hooks = lunco_hooks::HookRegistry::default();
        let (reg, rbac, _) = owner_of_r1();

        // Free vessel → anyone may take it. Both predicates already agree here.
        assert!(may_control(&hooks, &reg, &rbac, B, R2));
        assert!(reg.may_possess(B, R2));
        // Our own vessel → still ours.
        assert!(may_control(&hooks, &reg, &rbac, A, R1));

        // R1 is owned by A. `may_possess` alone refuses B outright...
        assert!(!reg.may_possess(B, R1), "precondition: exclusive refusal");
        // ...and with NO takeover policy registered, may_control fails closed too.
        assert!(
            !may_control(&hooks, &reg, &rbac, B, R1),
            "no policy ⇒ fail closed, current owner keeps the vessel"
        );

        // With a policy that ALLOWS the takeover, may_control must say yes — this is
        // the decision the possession command now commits atomically with its bind.
        struct AllowTakeover;
        impl lunco_hooks::ScriptHook for AllowTakeover {
            fn invoke(
                &self,
                _invocation: &lunco_hooks::HookInvocation<'_>,
            ) -> lunco_hooks::HookResult {
                Ok(lunco_hooks::HookValue::Bool(true))
            }
        }
        hooks.register(lunco_hooks::RegisteredHook {
            id: CONTROL_AUTHORITY_HOOK.to_string(),
            backend: "rust".into(),
            deterministic: true,
            hook: std::sync::Arc::new(AllowTakeover),
        });
        assert!(
            may_control(&hooks, &reg, &rbac, B, R1),
            "policy allows takeover ⇒ BOTH legs must allow it"
        );
    }

    fn owner_of_r1() -> (SessionRegistry, SessionRbac, CommandPolicyRegistry) {
        let mut reg = SessionRegistry::default();
        reg.claim(A, R1).unwrap();
        let mut rbac = SessionRbac::default();
        rbac.sessions.insert(
            A.0,
            UserSession {
                session_id: A,
                username: "Player A".into(),
                role: AuthorityRole::Operator,
                authenticated: true,
                token: Some("srv-token-a".into()),
            },
        );
        (reg, rbac, CommandPolicyRegistry::default())
    }

    #[test]
    fn clear_gid_releases_only_the_scene_entity() {
        let mut registry = SessionRegistry::default();
        registry.claim(A, R1).unwrap();
        registry.claim(A, R2).unwrap();

        assert_eq!(registry.clear_gid(R1), Some(A));
        assert_eq!(registry.owner_of(R1), None);
        assert_eq!(registry.owner_of(R2), Some(A));
        assert_eq!(registry.clear_gid(R1), None);
    }

    /// A blackout with NO policy registered changes nothing. The fact is inert on
    /// its own — refusing is a policy's decision, never the core's.
    #[test]
    fn control_path_down_alone_refuses_nothing() {
        let hooks = lunco_hooks::HookRegistry::default();
        let (reg, rbac, pol) = owner_of_r1();
        let mut paths = ControlPathRegistry::default();
        paths.set(R1, true);

        assert!(
            authorize(&hooks, &reg, &rbac, &pol, &paths, A, "SetPorts", Some(R1)).is_ok(),
            "no policy registered ⇒ the gate is unchanged, blackout or not"
        );
    }

    /// The school policy's actual job: refuse the human's drive in a blackout, and
    /// only the drive.
    #[test]
    fn policy_refuses_drive_while_control_path_is_down() {
        let hooks = lunco_hooks::HookRegistry::default();
        let (mut reg, rbac, pol) = owner_of_r1();
        // A owns R2 as well. The per-target assertion below needs a SECOND vessel A
        // may legitimately drive — an unowned one would be refused by the ownership
        // floor before the policy is ever consulted, and the test would pass for
        // entirely the wrong reason.
        reg.claim(A, R2).unwrap();
        hooks.register(lunco_hooks::RegisteredHook {
            id: AUTHORIZE_HOOK.to_string(),
            backend: "rust".into(),
            deterministic: true,
            hook: std::sync::Arc::new(TeleopPolicy),
        });

        // Link up: the owner drives.
        let up = ControlPathRegistry::default();
        let drive_up = authorize(&hooks, &reg, &rbac, &pol, &up, A, "SetPorts", Some(R1));

        // Link down: the same owner, same vessel, refused.
        let mut down = ControlPathRegistry::default();
        down.set(R1, true);
        let drive_down = authorize(&hooks, &reg, &rbac, &pol, &down, A, "SetPorts", Some(R1));
        // …but only DRIVING is refused — a blackout must not lock a student out of
        // possessing, looking around, or the scenario's own commands.
        let possess_down = authorize(
            &hooks,
            &reg,
            &rbac,
            &pol,
            &down,
            A,
            "AcquireControl",
            Some(R1),
        );
        // And a DIFFERENT vessel is unaffected: the fact is per-target.
        let other_down = authorize(&hooks, &reg, &rbac, &pol, &down, A, "SetPorts", Some(R2));

        assert!(drive_up.is_ok(), "link up ⇒ the owner drives");
        assert!(drive_down.is_err(), "link down ⇒ tele-op is refused");
        assert!(
            possess_down.is_ok(),
            "a blackout refuses driving, not everything"
        );
        assert!(other_down.is_ok(), "the blackout is per-target, not global");
    }

    /// `authorize_policy` is what the LOCAL keyboard path calls. It must apply the
    /// same policy WITHOUT the ownership floor — `drive_from_bindings` legitimately
    /// drives an unpossessed vessel, and inheriting the floor would break local play.
    #[test]
    fn local_gate_applies_policy_without_the_ownership_floor() {
        let hooks = lunco_hooks::HookRegistry::default();
        let (reg, rbac, pol) = owner_of_r1();
        hooks.register(lunco_hooks::RegisteredHook {
            id: AUTHORIZE_HOOK.to_string(),
            backend: "rust".into(),
            deterministic: true,
            hook: std::sync::Arc::new(TeleopPolicy),
        });

        let mut down = ControlPathRegistry::default();
        down.set(R2, true);

        // R2 is UNOWNED. The full gate refuses it on ownership alone...
        let full = authorize(&hooks, &reg, &rbac, &pol, &down, A, "SetPorts", Some(R2));
        // ...but the local path must still be able to drive an unpossessed vessel,
        // so it consults the policy only — which here refuses R2 for the blackout,
        // not for the ownership.
        let local_blacked = authorize_policy(&hooks, &rbac, &down, A, "SetPorts", Some(R2), false);
        let clear = ControlPathRegistry::default();
        let local_clear = authorize_policy(&hooks, &rbac, &clear, A, "SetPorts", Some(R2), false);

        assert!(full.is_err(), "the wire floor refuses an unowned target");
        assert!(
            local_blacked.is_err(),
            "the local path still honours the policy"
        );
        assert!(
            local_clear.is_ok(),
            "…and with no blackout the local path drives an unpossessed vessel — \
             applying the ownership floor here would have broken ordinary local play"
        );
    }

    /// Autonomy keeps driving in a blackout. That is the lesson — the rover is on
    /// its own, not disabled.
    #[test]
    fn policy_exempts_autonomy_from_the_blackout() {
        let hooks = lunco_hooks::HookRegistry::default();
        let mut reg = SessionRegistry::default();
        reg.claim(B, R1).unwrap();
        let mut rbac = SessionRbac::default();
        rbac.sessions.insert(
            B.0,
            UserSession {
                session_id: B,
                username: "autopilot".into(),
                role: AuthorityRole::AiAgent,
                authenticated: true,
                token: Some("srv-token-b".into()),
            },
        );
        let pol = CommandPolicyRegistry::default();
        hooks.register(lunco_hooks::RegisteredHook {
            id: AUTHORIZE_HOOK.to_string(),
            backend: "rust".into(),
            deterministic: true,
            hook: std::sync::Arc::new(TeleopPolicy),
        });

        let mut down = ControlPathRegistry::default();
        down.set(R1, true);
        let ai_drive = authorize(&hooks, &reg, &rbac, &pol, &down, B, "SetPorts", Some(R1));

        assert!(ai_drive.is_ok(), "an AiAgent drives through a blackout");
    }

    #[test]
    fn control_path_registry_is_per_gid_and_clearable() {
        let mut paths = ControlPathRegistry::default();
        assert!(
            !paths.is_down(R1),
            "unknown ⇒ reachable, so the resource is inert by default"
        );
        paths.set(R1, true);
        assert!(paths.is_down(R1));
        assert!(!paths.is_down(R2));
        paths.set(R1, false);
        assert!(!paths.is_down(R1), "restoring must actually clear it");
        paths.set(R1, true);
        paths.clear();
        assert!(
            !paths.is_down(R1),
            "clear() drops every blackout (scene teardown)"
        );
    }

    #[test]
    fn default_policy_is_exclusive() {
        assert_eq!(
            SessionRegistry::default().policy(),
            PossessionPolicy::Exclusive
        );
    }

    // ── Input-ack watermark (review N1) ───────────────────────────────────────

    /// **THE re-possession bug.** Client A drives rover R up to `seq = 5000` and
    /// releases; client B possesses R and its `seq` stream restarts at 1. Under the
    /// old gid-only `max(seq)` watermark the host kept stamping 5000 into every
    /// snapshot forever — B's reconcile latched 5000 as `last_reconciled`, found no
    /// prediction at that seq, and early-returned on every later (lower) ack: B's
    /// prediction was never reconciled again, and the rover it was driving drifted
    /// without bound. No attacker, no packet loss — just two players and one rover.
    #[test]
    fn ack_watermark_resets_when_a_vessel_changes_hands() {
        let mut reg = SessionRegistry::default();
        let mut applied = AppliedInputSeq::default();

        // A possesses R1 and drives it a long way into its seq stream.
        reg.claim(A, R1).expect("A claims R1");
        applied.record(R1, Some(A), 4000);
        applied.record(R1, Some(A), 5000);
        assert_eq!(applied.ack(R1), 5000);

        // A releases; B possesses. The watermark must NOT survive the handover —
        // this is what `sync_applied_seq_owners` calls on the host each time the
        // ownership table changes, i.e. BEFORE B has sent a single input.
        reg.release_session(A);
        reg.claim(B, R1).expect("B claims R1");
        applied.sync_owners(&reg);
        assert_eq!(
            applied.ack(R1),
            0,
            "a re-possessed vessel must not keep acking the previous owner's seq"
        );
        assert_eq!(applied.slot(R1).owner, Some(B));

        // B's stream starts at 1 and is acked normally from there.
        applied.record(R1, Some(B), 1);
        assert_eq!(applied.ack(R1), 1);
        applied.record(R1, Some(B), 2);
        assert_eq!(applied.ack(R1), 2);
    }

    /// The other half of the same invariant: even without a `sync_owners` pass, the
    /// first input from a NEW owner rebinds the slot instead of being compared
    /// against the previous owner's watermark.
    #[test]
    fn ack_watermark_rebinds_on_first_input_from_a_new_owner() {
        let mut applied = AppliedInputSeq::default();
        applied.record(R1, Some(A), 5000);
        applied.record(R1, Some(B), 1);
        assert_eq!(applied.ack(R1), 1, "B's seq stream is its own, not A's");
        assert_eq!(applied.slot(R1).owner, Some(B));
    }

    /// The acknowledgement says how many steps have integrated the input, so the
    /// owning client can place a snapshot on its own prediction timeline.
    #[test]
    fn refused_commands_count_all_and_keep_the_latest() {
        let mut refused = RefusedCommands::default();
        for number in 0..REFUSED_COMMANDS_KEPT + 3 {
            refused.record(&CommandRefusedByHost {
                command: format!("Command{number}"),
                reason: "refused".into(),
            });
        }
        assert_eq!(refused.total, (REFUSED_COMMANDS_KEPT + 3) as u64);
        let kept: Vec<_> = refused.recent().map(|(command, _)| command).collect();
        assert_eq!(kept.len(), REFUSED_COMMANDS_KEPT);
        assert_eq!(kept.first(), Some(&"Command3"));
        assert_eq!(
            kept.last().copied(),
            Some(format!("Command{}", REFUSED_COMMANDS_KEPT + 2).as_str())
        );
    }

    #[test]
    fn ack_counts_the_steps_that_integrated_the_input() {
        let mut applied = AppliedInputSeq::default();
        applied.record(R1, Some(A), 3);
        assert_eq!(applied.input_steps(R1, 100), 0, "no step has run yet");
        applied.stamp_integrated(100);
        assert_eq!(applied.input_steps(R1, 100), 1);
        assert_eq!(applied.input_steps(R1, 105), 6);
        // A later tick's stamp does not move the first step of the same input.
        applied.stamp_integrated(101);
        assert_eq!(applied.input_steps(R1, 105), 6);
        // A newer input starts its own count at the next step.
        applied.record(R1, Some(A), 4);
        assert_eq!(applied.input_steps(R1, 105), 0);
        applied.stamp_integrated(106);
        assert_eq!(applied.input_steps(R1, 106), 1);
        // A body with no input stream reports none.
        assert_eq!(applied.input_steps(R2, 106), 0);
    }

    /// A hostile (or corrupt) `SetPorts { seq: u32::MAX }` used to poison the gid
    /// permanently for every future owner: nothing could ever exceed the watermark
    /// again, so no ack was ever "new" and the owner's reconcile early-returned for
    /// the rest of the process's life. An implausible jump is now simply dropped.
    #[test]
    fn ack_watermark_ignores_an_implausible_seq_jump() {
        let mut applied = AppliedInputSeq::default();
        applied.record(R1, Some(A), 5);
        applied.record(R1, Some(A), u32::MAX);
        assert_eq!(applied.ack(R1), 5, "u32::MAX must not become the watermark");
        // A jump just past the window is refused; one inside it is accepted.
        applied.record(R1, Some(A), 5 + MAX_SEQ_JUMP + 1);
        assert_eq!(applied.ack(R1), 5);
        applied.record(R1, Some(A), 5 + MAX_SEQ_JUMP);
        assert_eq!(applied.ack(R1), 5 + MAX_SEQ_JUMP);
    }

    /// **The other side of the same coin, and it bit this fix in review.** A client's
    /// `seq` counter is per (vessel, client) and does NOT restart when the vessel
    /// changes hands — so a peer that re-possesses a rover it drove earlier resumes at
    /// 5001 against a freshly-zeroed slot. If the plausibility window were applied to
    /// that first sample it would refuse the returning owner's every input for the
    /// rest of the session: the exact class of permanent, silent breakage N1 is about,
    /// just from the opposite direction. The first seq of a stream is the baseline.
    #[test]
    fn a_returning_owner_resumes_its_own_seq_stream() {
        let mut reg = SessionRegistry::default();
        let mut applied = AppliedInputSeq::default();
        let mut buf = BufferedClientInputs::default();

        // A drove R1 up to 5000, then B took it, then A takes it back.
        reg.claim(A, R1).unwrap();
        applied.record(R1, Some(A), 5000);
        reg.release_session(A);
        reg.claim(B, R1).unwrap();
        applied.sync_owners(&reg);
        buf.end_stream(R1);
        reg.release_session(B);
        reg.claim(A, R1).unwrap();
        applied.sync_owners(&reg);
        buf.end_stream(R1);

        // A's client picks up where ITS counter left off — far past the zeroed slot.
        buf.push(R1, control_frame(5001, vec![("throttle".into(), 1.0)]))
            .unwrap();
        buf.push(R1, control_frame(5002, vec![("throttle".into(), 1.0)]))
            .unwrap();
        assert!(
            !buf.peek_for_tick(R1).is_empty(),
            "the returning owner must be able to drive"
        );
        buf.commit(R1, 5001, 1).unwrap();
        applied.record(R1, Some(A), buf.cursor(R1));
        assert_eq!(applied.ack(R1), 5001);
        buf.commit(R1, 5002, 1).unwrap();
        applied.record(R1, Some(A), buf.cursor(R1));
        assert_eq!(applied.ack(R1), 5002, "and to keep being acked");
    }

    /// The watermark map is pruned on the same live set as the rest of the
    /// replication state — gids are never reused, so without this a long-lived host
    /// leaks one slot per despawned vessel forever.
    #[test]
    fn ack_watermarks_are_pruned_with_the_live_set() {
        let mut applied = AppliedInputSeq::default();
        applied.record(R1, Some(A), 3);
        applied.record(R2, Some(B), 7);
        assert_eq!(applied.len(), 2);
        applied.retain_gids(|gid| gid == R1); // R2 despawned
        assert_eq!(applied.len(), 1);
        assert_eq!(applied.ack(R2), 0);
        assert_eq!(applied.ack(R1), 3);
    }

    // ── Per-tick input consumption (review N2) ────────────────────────────────

    /// **The ack must be what the host INTEGRATED, not what it received.** The host
    /// drains the wire on the RENDER clock, so a frame can deliver K of the client's
    /// per-fixed-tick inputs at once; physics still runs exactly one of them per
    /// fixed tick. `cursor` is that "one per tick" watermark — acking `max(seq)` at
    /// receive time claimed K inputs applied when one had been, the client dropped
    /// K−1 predicted frames it had really simulated, and the divergence scaled with
    /// how much the input CHANGED across those frames (i.e. it showed up on turns
    /// and stops — the post-turn oscillation).
    #[test]
    fn buffered_inputs_are_consumed_one_per_tick_and_the_ack_follows() {
        let mut buf = BufferedClientInputs::default();
        let mut applied = AppliedInputSeq::default();
        // One render frame delivers three ticks' worth of steering input.
        buf.push(R1, control_frame(1, vec![("steer".into(), 0.0)]))
            .unwrap();
        buf.push(R1, control_frame(2, vec![("steer".into(), 0.5)]))
            .unwrap();
        buf.push(R1, control_frame(3, vec![("steer".into(), 1.0)]))
            .unwrap();
        assert_eq!(buf.cursor(R1), 0, "nothing integrated yet");

        for expected_seq in 1..=3u32 {
            let mut frames = buf.peek_for_tick(R1);
            assert_eq!(frames.len(), 1, "one input per fixed tick");
            let frame = frames.remove(0);
            assert_eq!(buf.cursor(R1), expected_seq - 1);
            assert!(
                buf.commit(R1, expected_seq + 1, 1).is_err(),
                "cannot skip an earlier action"
            );
            buf.commit(R1, expected_seq, 1).unwrap();
            assert_eq!(buf.cursor(R1), expected_seq);
            applied.record(R1, Some(A), buf.cursor(R1));
            assert_eq!(
                applied.ack(R1),
                expected_seq,
                "the ack must name the seq physics actually ran this tick"
            );
            // …and each tick sees its OWN steer value, not just the last one.
            let super::PortControlAction::Writes(writes) = frame.action else {
                panic!("expected writes")
            };
            let steer = writes.iter().find(|(n, _)| n == "steer").map(|(_, v)| *v);
            assert_eq!(steer, Some((expected_seq as f64 - 1.0) * 0.5));
        }
        // The queue consumes an action once; persistent values belong to the port owner.
        assert!(buf.peek_for_tick(R1).is_empty());
        assert_eq!(applied.slot(R1).seq, 3);
    }

    /// The host runs each input for as many ticks as its producer did: an
    /// action waits for the producer's spacing from the previous one, a late
    /// one is due at once and becomes the reference, and the wait is bounded.
    #[test]
    fn an_action_is_due_at_its_producers_spacing() {
        let frame = |seq, tick| super::InputFrame {
            tick,
            ..control_frame(seq, vec![("steer".into(), 0.1)])
        };
        let mut buf = BufferedClientInputs::default();
        assert!(!buf.due(R1, 500), "nothing waits");

        buf.push(R1, frame(1, 100)).unwrap();
        assert!(buf.due(R1, 500), "the first action of a stream");
        buf.commit(R1, 1, 500).unwrap();

        // Ten producer ticks later, and it arrives after only eight host ticks.
        buf.push(R1, frame(2, 110)).unwrap();
        assert!(!buf.due(R1, 508));
        assert!(!buf.due(R1, 509));
        assert!(buf.due(R1, 510));
        buf.commit(R1, 2, 510).unwrap();

        // The next one arrives 20 host ticks late; the one after it keeps its
        // spacing from where that one was committed.
        buf.push(R1, frame(3, 120)).unwrap();
        assert!(buf.due(R1, 540));
        buf.commit(R1, 3, 540).unwrap();
        buf.push(R1, frame(4, 125)).unwrap();
        assert!(!buf.due(R1, 544));
        assert!(buf.due(R1, 545));
        buf.commit(R1, 4, 545).unwrap();

        // A producer tick that jumped is not waited for beyond the bound.
        buf.push(R1, frame(5, 9_000)).unwrap();
        let first_seen = 546;
        assert!(!buf.due(R1, first_seen));
        assert!(!buf.due(R1, first_seen + BufferedClientInputs::MAX_HOLD_TICKS - 1));
        assert!(buf.due(R1, first_seen + BufferedClientInputs::MAX_HOLD_TICKS));
        buf.commit(R1, 5, 552).unwrap();

        // A producer tick that went back, and an action without a tick.
        buf.push(R1, frame(6, 8_000)).unwrap();
        assert!(buf.due(R1, 553));
        buf.commit(R1, 6, 553).unwrap();
        buf.push(R1, frame(7, 0)).unwrap();
        assert!(buf.due(R1, 554));
        buf.commit(R1, 7, 554).unwrap();
        buf.push(R1, frame(8, 8_010)).unwrap();
        assert!(
            !buf.due(R1, 555),
            "an action without a tick is no reference"
        );

        // A new stream starts without a reference.
        buf.end_stream(R1);
        buf.push(R1, frame(9, 8_500)).unwrap();
        assert!(buf.due(R1, 556));
    }

    /// A vessel that changes hands must not hand the new owner the PREVIOUS owner's
    /// queued-but-unintegrated inputs — that would be a control leak, not just a
    /// stale ack. (`sync_applied_seq_owners` ends the stream for exactly this.)
    #[test]
    fn buffered_inputs_are_dropped_when_a_vessel_changes_hands() {
        let mut buf = BufferedClientInputs::default();
        buf.push(R1, control_frame(1, vec![("throttle".into(), 1.0)]))
            .unwrap();
        buf.push(R1, control_frame(2, vec![("throttle".into(), 1.0)]))
            .unwrap();
        buf.end_stream(R1);
        assert!(
            buf.peek_for_tick(R1).is_empty(),
            "A's inputs must not drive B's vessel"
        );
        assert_eq!(buf.cursor(R1), 0);
    }

    #[test]
    fn ordered_control_release_fences_late_writes_without_latching() {
        let mut buf = BufferedClientInputs::default();
        buf.push(R1, control_frame(1, vec![("force_x".into(), 12.0)]))
            .unwrap();
        buf.push(
            R1,
            super::InputFrame {
                seq: 3,
                tick: 3,
                producer: A,
                action: super::PortControlAction::ReleasePort("force_x".into()),
                control_levels: Vec::new(),
            },
        )
        .unwrap();
        assert_eq!(buf.peek_for_tick(R1)[0].seq, 1);
        buf.commit(R1, 1, 1).unwrap();
        buf.commit(R1, 3, 1).unwrap();
        assert!(
            buf.push(R1, control_frame(2, vec![("force_x".into(), 4.0)]))
                .is_err()
        );
        assert!(buf.peek_for_tick(R1).is_empty());
        assert_eq!(buf.cursor(R1), 3);
    }

    #[test]
    fn a_late_packet_of_an_earlier_possession_is_refused() {
        let push = |buf: &mut BufferedClientInputs, producer, seq| {
            let mut frame = control_frame(seq, vec![("throttle".into(), 1.0)]);
            frame.producer = producer;
            buf.push(R1, frame)
        };
        let mut buf = BufferedClientInputs::default();
        push(&mut buf, A, 1).unwrap();
        push(&mut buf, A, 5).unwrap();
        // A releases the vessel; seq 3 is still on its way when A takes it back.
        buf.end_stream_unless_owned(R1, None);
        assert!(push(&mut buf, A, 3).is_err());
        assert!(push(&mut buf, A, 5).is_err());
        assert!(buf.peek_for_tick(R1).is_empty());
        push(&mut buf, A, 6).unwrap();
        // Another producer starts its own stream at 1, before the owner sync runs.
        push(&mut buf, B, 1).unwrap();
        assert_eq!(buf.peek_for_tick(R1)[0].producer, B);
        buf.end_stream_unless_owned(R1, Some(B));
        buf.commit(R1, 1, 1).unwrap();
        assert_eq!(buf.cursor(R1), 1);
        // A's gap is the baseline of a new stream, not a jump within one.
        push(&mut buf, A, 6 + MAX_SEQ_JUMP + 1).unwrap();
        buf.forget_session(A);
        push(&mut buf, A, 1).unwrap();
    }

    #[test]
    fn partial_writes_of_one_tick_are_consumed_together() {
        let mut buf = BufferedClientInputs::default();
        for (seq, tick) in [(1, 7), (2, 7), (3, 8), (4, 0), (5, 0)] {
            let mut frame = control_frame(seq, vec![("steer".into(), 1.0)]);
            frame.tick = tick;
            buf.push(R1, frame).unwrap();
        }
        let mut groups = Vec::new();
        loop {
            let group = buf
                .peek_for_tick(R1)
                .iter()
                .map(|frame| frame.seq)
                .collect::<Vec<_>>();
            if group.is_empty() {
                break;
            }
            for &seq in &group {
                buf.commit(R1, seq, 1).unwrap();
            }
            groups.push(group);
        }
        assert_eq!(groups, [vec![1, 2], vec![3], vec![4], vec![5]]);
    }

    #[test]
    fn sequence_window_accepts_its_boundary_only() {
        assert!(super::admit_input_sequence(1, 1 + MAX_SEQ_JUMP).is_ok());
        assert!(super::admit_input_sequence(1, 2 + MAX_SEQ_JUMP).is_err());
        assert!(super::admit_input_sequence(0, 5000).is_ok());
        assert!(super::admit_input_sequence(0, 0).is_err());
        assert!(super::admit_input_sequence(0, u32::MAX).is_err());
    }

    #[test]
    fn authority_role_lattice() {
        use AuthorityRole::*;
        // Owner satisfies everything.
        for r in [Owner, Operator, Observer, AiAgent] {
            assert!(Owner.satisfies(r), "Owner should satisfy {r:?}");
        }
        // Operator and AiAgent each satisfy themselves + the Observer floor…
        assert!(Operator.satisfies(Operator));
        assert!(Operator.satisfies(Observer));
        assert!(AiAgent.satisfies(AiAgent));
        assert!(AiAgent.satisfies(Observer));
        // …but are incomparable to each other and never grant Owner.
        assert!(!Operator.satisfies(AiAgent));
        assert!(!AiAgent.satisfies(Operator));
        assert!(!Operator.satisfies(Owner));
        assert!(!AiAgent.satisfies(Owner));
        // Observer is the floor: only satisfies Observer.
        assert!(Observer.satisfies(Observer));
        assert!(!Observer.satisfies(Operator));
        assert!(!Observer.satisfies(AiAgent));
        assert!(!Observer.satisfies(Owner));
    }

    #[test]
    fn exclusive_first_claim_wins_and_blocks_others() {
        let mut reg = SessionRegistry::default();
        assert!(reg.claim(A, R1).is_ok());
        assert_eq!(reg.owner_of(R1), Some(A));
        // A different session cannot take an owned vessel.
        assert_eq!(reg.claim(B, R1), Err(A));
        assert_eq!(reg.owner_of(R1), Some(A)); // unchanged
        // Same session re-claim is idempotent.
        assert!(reg.claim(A, R1).is_ok());
        assert_eq!(reg.owner_of(R1), Some(A));
    }

    #[test]
    fn exclusive_may_possess_reflects_ownership() {
        let mut reg = SessionRegistry::default();
        assert!(reg.may_possess(A, R1)); // free
        reg.claim(A, R1).unwrap();
        assert!(reg.may_possess(A, R1)); // owns it
        assert!(!reg.may_possess(B, R1)); // taken by another
        assert!(reg.may_possess(B, R2)); // a different, free rover
    }

    #[test]
    fn lastwins_steals_and_always_permits() {
        let mut reg = SessionRegistry::default();
        reg.set_policy(PossessionPolicy::LastWins);
        reg.claim(A, R1).unwrap();
        assert_eq!(reg.owner_of(R1), Some(A));
        // B steals it — claim succeeds and ownership flips.
        assert!(reg.claim(B, R1).is_ok());
        assert_eq!(reg.owner_of(R1), Some(B));
        // may_possess is unconditionally true under LastWins.
        assert!(reg.may_possess(A, R1));
        assert!(reg.may_possess(B, R1));
    }

    #[test]
    fn release_session_frees_all_its_vessels_only() {
        let mut reg = SessionRegistry::default();
        reg.claim(A, R1).unwrap();
        reg.claim(A, R2).unwrap();
        reg.claim(B, 0xC3).unwrap();
        let mut freed = reg.release_session(A);
        freed.sort_unstable();
        assert_eq!(freed, vec![R1, R2]);
        assert_eq!(reg.owner_of(R1), None);
        assert_eq!(reg.owner_of(R2), None);
        assert_eq!(reg.owner_of(0xC3), Some(B)); // B untouched
        // Freed vessel is now claimable by anyone, even under Exclusive.
        assert!(reg.claim(B, R1).is_ok());
    }

    #[test]
    fn release_session_except_keeps_the_handoff_target() {
        let mut reg = SessionRegistry::default();
        reg.claim(A, R1).unwrap();
        reg.claim(A, R2).unwrap();
        reg.claim(B, 0xC3).unwrap();

        let mut freed = reg.release_session_except(A, R2);
        freed.sort_unstable();
        assert_eq!(freed, vec![R1]);
        assert_eq!(reg.owner_of(R1), None);
        assert_eq!(reg.owner_of(R2), Some(A));
        assert_eq!(reg.owner_of(0xC3), Some(B));
        assert!(reg.claim(A, R2).is_ok(), "keeping the target is idempotent");
    }

    #[test]
    fn owns_is_exact_session_match() {
        let mut reg = SessionRegistry::default();
        reg.claim(A, R1).unwrap();
        assert!(reg.owns(A, R1));
        assert!(!reg.owns(B, R1));
        assert!(!reg.owns(A, R2)); // unowned
    }

    #[test]
    fn replace_all_preserves_policy() {
        // The host broadcasts only the owner table; a client's replace_all must
        // NOT reset the arbitration policy (it's a separate field).
        let mut reg = SessionRegistry::default();
        reg.set_policy(PossessionPolicy::LastWins);
        reg.replace_all([(R1, A), (R2, B)]);
        assert_eq!(reg.policy(), PossessionPolicy::LastWins); // survived
        assert_eq!(reg.owner_of(R1), Some(A));
        assert_eq!(reg.owner_of(R2), Some(B));
    }

    #[test]
    fn snapshot_roundtrips_host_to_client() {
        let mut host = SessionRegistry::default();
        host.claim(A, R1).unwrap();
        host.claim(B, R2).unwrap();
        let mut client = SessionRegistry::default();
        client.replace_all(host.snapshot().into_iter().map(|(g, s)| (g, SessionId(s))));
        assert_eq!(client.owner_of(R1), Some(A));
        assert_eq!(client.owner_of(R2), Some(B));
    }

    #[test]
    fn authorize_drive_requires_ownership() {
        let hooks = lunco_hooks::HookRegistry::default();
        let pol = CommandPolicyRegistry::default();
        // No mission has declared a blackout: the gate must behave exactly as before.
        let paths = ControlPathRegistry::default();
        let mut reg = SessionRegistry::default();
        reg.claim(A, R1).unwrap();
        let mut rbac = SessionRbac::default();
        rbac.sessions.insert(
            A.0,
            UserSession {
                session_id: A,
                username: "Player A".to_string(),
                role: AuthorityRole::Operator,
                authenticated: true,
                token: Some("srv-token-a".to_string()),
            },
        );
        rbac.sessions.insert(
            B.0,
            UserSession {
                session_id: B,
                username: "Player B".to_string(),
                role: AuthorityRole::Operator,
                authenticated: true,
                token: Some("srv-token-b".to_string()),
            },
        );

        // The owner may issue control commands.
        assert!(authorize(&hooks, &reg, &rbac, &pol, &paths, A, "SetPorts", Some(R1)).is_ok());
        assert!(authorize(&hooks, &reg, &rbac, &pol, &paths, A, "SetPorts", Some(R1)).is_ok());
        // A non-owner may not.
        assert!(authorize(&hooks, &reg, &rbac, &pol, &paths, B, "SetPorts", Some(R1)).is_err());
        // A control command with no target is rejected.
        assert!(authorize(&hooks, &reg, &rbac, &pol, &paths, A, "SetPorts", None).is_err());
        // Possession + structural commands are always allowed (arbitration is in
        // `claim`, not the authority gate).
        assert!(
            authorize(
                &hooks,
                &reg,
                &rbac,
                &pol,
                &paths,
                B,
                "AcquireControl",
                Some(R1)
            )
            .is_ok()
        );
        assert!(authorize(&hooks, &reg, &rbac, &pol, &paths, B, "SpawnEntity", None).is_ok());

        // An authenticated Observer that *owns* the rover may still drive it:
        // ownership is the gate, not the Operator role. (A client connects as
        // Observer and may never send an UpdateProfile to be promoted.)
        let mut observer_rbac = SessionRbac::default();
        for s in [A, B] {
            observer_rbac.sessions.insert(
                s.0,
                UserSession {
                    session_id: s,
                    username: "Observer".to_string(),
                    role: AuthorityRole::Observer,
                    authenticated: true,
                    token: Some(format!("srv-token-{}", s.0)),
                },
            );
        }
        // Owner-Observer A may drive what it owns, and possess/structural commands.
        assert!(
            authorize(
                &hooks,
                &reg,
                &observer_rbac,
                &pol,
                &paths,
                A,
                "SetPorts",
                Some(R1)
            )
            .is_ok()
        );
        assert!(
            authorize(
                &hooks,
                &reg,
                &observer_rbac,
                &pol,
                &paths,
                A,
                "AcquireControl",
                Some(R1)
            )
            .is_ok()
        );
        // An authenticated non-owner is still rejected by the ownership gate.
        assert!(
            authorize(
                &hooks,
                &reg,
                &observer_rbac,
                &pol,
                &paths,
                B,
                "SetPorts",
                Some(R1)
            )
            .is_err()
        );

        // The authenticated FLOOR remains: an UNauthenticated session is rejected
        // even for an owned entity (RBAC infra stays wired, just not role-gated).
        let mut unauth_rbac = SessionRbac::default();
        unauth_rbac.sessions.insert(
            A.0,
            UserSession {
                session_id: A,
                username: "Player A".to_string(),
                role: AuthorityRole::Observer,
                authenticated: false,
                token: None,
            },
        );
        assert!(
            authorize(
                &hooks,
                &reg,
                &unauth_rbac,
                &pol,
                &paths,
                A,
                "SetPorts",
                Some(R1)
            )
            .is_err()
        );

        // M2: a session that is `authenticated` but carries NO server-issued token
        // is rejected even for an entity it owns. This is the gate that stops a
        // name-only `UpdateProfile` from minting authority — a credential the
        // server (not the client) created is now required.
        let mut tokenless_rbac = SessionRbac::default();
        tokenless_rbac.sessions.insert(
            A.0,
            UserSession {
                session_id: A,
                username: "Player A".to_string(),
                role: AuthorityRole::Operator,
                authenticated: true,
                token: None,
            },
        );
        assert!(
            authorize(
                &hooks,
                &reg,
                &tokenless_rbac,
                &pol,
                &paths,
                A,
                "SetPorts",
                Some(R1)
            )
            .is_err()
        );
        assert!(
            authorize(
                &hooks,
                &reg,
                &tokenless_rbac,
                &pol,
                &paths,
                A,
                "AcquireControl",
                Some(R1)
            )
            .is_err()
        );
    }

    #[test]
    fn unregistered_command_is_open_by_default() {
        let hooks = lunco_hooks::HookRegistry::default();
        // The RBAC-readiness invariant: a command with no declared policy resolves
        // to OPEN, so any authenticated Observer may issue it with no target. This
        // keeps "everything works by default" true while the gate is data-driven.
        let pol = CommandPolicyRegistry::default();
        // No mission has declared a blackout: the gate must behave exactly as before.
        let paths = ControlPathRegistry::default();
        assert_eq!(pol.policy_for("SomeBrandNewCommand"), CommandPolicy::OPEN);

        let reg = SessionRegistry::default();
        let mut rbac = SessionRbac::default();
        rbac.sessions.insert(
            A.0,
            UserSession {
                session_id: A,
                username: "Observer".to_string(),
                role: AuthorityRole::Observer,
                authenticated: true,
                token: Some("srv-token-a".to_string()),
            },
        );
        assert!(
            authorize(
                &hooks,
                &reg,
                &rbac,
                &pol,
                &paths,
                A,
                "SomeBrandNewCommand",
                None
            )
            .is_ok()
        );
    }

    #[test]
    fn override_tightens_a_command_without_touching_the_gate() {
        let hooks = lunco_hooks::HookRegistry::default();
        // The RBAC switch: an operator locks `SpawnEntity` down to `Operator` at
        // runtime. The gate code is unchanged — only data in the registry differs.
        let mut pol = CommandPolicyRegistry::default();
        let paths = ControlPathRegistry::default();
        pol.set_override(
            "SpawnEntity",
            CommandPolicy {
                min_role: AuthorityRole::Operator,
                ownership_gated: false,
            },
        );

        let reg = SessionRegistry::default();
        let mut rbac = SessionRbac::default();
        rbac.sessions.insert(
            A.0,
            UserSession {
                session_id: A,
                username: "Observer".to_string(),
                role: AuthorityRole::Observer,
                authenticated: true,
                token: Some("srv-token-a".to_string()),
            },
        );
        rbac.sessions.insert(
            B.0,
            UserSession {
                session_id: B,
                username: "Operator".to_string(),
                role: AuthorityRole::Operator,
                authenticated: true,
                token: Some("srv-token-b".to_string()),
            },
        );

        // Observer is rejected for the tightened command…
        assert!(authorize(&hooks, &reg, &rbac, &pol, &paths, A, "SpawnEntity", None).is_err());
        // …a still-open command (AcquireControl) is unaffected…
        assert!(authorize(&hooks, &reg, &rbac, &pol, &paths, A, "AcquireControl", None).is_ok());
        // …and an Operator passes the tightened command.
        assert!(authorize(&hooks, &reg, &rbac, &pol, &paths, B, "SpawnEntity", None).is_ok());

        // Clearing the override restores open-by-default.
        pol.clear_override("SpawnEntity");
        assert!(authorize(&hooks, &reg, &rbac, &pol, &paths, A, "SpawnEntity", None).is_ok());
    }
}

#[cfg(test)]
mod session_input_stream_tests {
    use super::{
        PendingSessionInputs, SessionInputPayload, SessionInputProducer, SessionInputRecord,
        SessionInputStream, SessionInputStreamState,
    };
    use lunco_command_contracts::SessionId;

    #[test]
    fn network_input_uses_authenticated_session_and_rejects_claimed_producer() {
        let origin = lunco_core::CommandOrigin::Network {
            session_id: SessionId(7),
        };
        assert_eq!(
            SessionInputProducer::from_command_origin(Some(origin), None, "ReleasePort"),
            Ok(SessionInputProducer::Network {
                session_id: SessionId(7)
            })
        );
        assert!(
            SessionInputProducer::from_command_origin(Some(origin), Some(8), "ReleasePort")
                .is_err()
        );
    }

    #[test]
    fn local_user_input_uses_the_local_session_as_its_producer_identity() {
        let origin = lunco_core::CommandOrigin::LocalUser {
            session_id: SessionId(7),
        };
        assert_eq!(
            SessionInputProducer::from_command_origin(Some(origin), None, "SetPorts"),
            Ok(SessionInputProducer::LocalUser {
                session_id: SessionId(7),
            })
        );
        assert!(
            SessionInputProducer::from_command_origin(Some(origin), Some(8), "SetPorts").is_err()
        );
    }

    use crate::MAX_SESSION_INPUT_RECORDS;

    fn physical_record(tick: u64, sequence: u64) -> SessionInputRecord {
        SessionInputRecord {
            producer: super::SessionInputProducer::PhysicalController {
                session_id: SessionId(7),
            },
            target: lunco_core::GlobalEntityId::from_raw(42),
            scene_generation: 3,
            effective_tick: tick,
            sequence,
            payload: SessionInputPayload::PhysicalIntentFrame {
                intent_ids: vec!["forward".to_owned()],
            },
        }
    }

    #[test]
    fn capture_rejects_a_record_limit_above_the_archive_bound() {
        let mut stream = SessionInputStream::default();
        let error = stream
            .begin(MAX_SESSION_INPUT_RECORDS + 1)
            .expect_err("capture limit must fit the versioned archive contract");

        assert!(error.contains("record maximum"));
        assert_eq!(stream.state(), SessionInputStreamState::Idle);
        assert!(stream.records().is_empty());
    }

    #[test]
    fn capture_fails_visibly_instead_of_reordering_or_dropping_records() {
        let mut stream = SessionInputStream::default();
        stream.begin(3).expect("capture starts");
        stream
            .append(physical_record(10, 1))
            .expect("first record retained");
        stream
            .append(physical_record(10, 2))
            .expect("next ordered record retained");

        let error = stream
            .append(physical_record(10, 2))
            .expect_err("duplicate admission order must fail capture");
        assert!(error.contains("order must increase"));
        assert_eq!(stream.state(), SessionInputStreamState::Failed);
        assert_eq!(stream.records().len(), 2);
        assert_eq!(stream.failure(), Some(error.as_str()));
    }

    #[test]
    fn capture_fails_closed_on_invalid_payload_and_producer_pairing() {
        let mut invalid_payload = physical_record(10, 1);
        invalid_payload.payload = SessionInputPayload::PhysicalIntentFrame {
            intent_ids: vec!["unknown-intent".to_owned()],
        };
        let mut mismatched_producer = physical_record(10, 1);
        mismatched_producer.producer = SessionInputProducer::DirectCommand { producer_id: 7 };
        let mut mismatched_lifecycle = physical_record(10, 1);
        mismatched_lifecycle.producer = SessionInputProducer::RuntimeLifecycle;
        mismatched_lifecycle.payload = SessionInputPayload::SimulatedIntentChange {
            intent: "forward".to_owned(),
            held: true,
            correlation_id: 19,
        };
        let mut mismatched_lifecycle_release = physical_record(10, 1);
        mismatched_lifecycle_release.producer =
            SessionInputProducer::DirectCommand { producer_id: 7 };
        mismatched_lifecycle_release.payload = SessionInputPayload::ControlInputsReleased;

        for (record, expected_error) in [
            (invalid_payload, "unknown intent"),
            (mismatched_producer, "physical intent frame requires"),
            (mismatched_lifecycle, "runtime lifecycle producer requires"),
            (
                mismatched_lifecycle_release,
                "control input lifecycle release requires",
            ),
        ] {
            let mut stream = SessionInputStream::default();
            stream.begin(4).expect("capture starts");

            let error = stream
                .append(record)
                .expect_err("invalid input must stop capture before retention");
            assert!(error.contains(expected_error), "{error}");
            assert_eq!(stream.state(), SessionInputStreamState::Failed);
            assert!(stream.records().is_empty());
            assert_eq!(stream.failure(), Some(error.as_str()));
        }
    }

    #[test]
    fn bounded_capture_stops_without_silently_evicting_admitted_inputs() {
        let mut stream = SessionInputStream::default();
        stream.begin(1).expect("capture starts");
        stream
            .append(physical_record(10, 1))
            .expect("first record retained");

        let error = stream
            .append(physical_record(11, 1))
            .expect_err("capacity overflow must be visible");
        assert!(error.contains("record limit"));
        assert_eq!(stream.state(), SessionInputStreamState::Failed);
        assert_eq!(stream.records(), &[physical_record(10, 1)]);
    }

    #[test]
    fn pending_session_inputs_share_order_and_drain_at_their_effective_tick() {
        let mut pending = PendingSessionInputs::default();
        let mut order = lunco_control_core::SimulationInputOrderAllocator::default();
        let target = lunco_core::GlobalEntityId::from_raw(42);
        let producer = SessionInputProducer::DirectCommand { producer_id: 7 };
        let payload = SessionInputPayload::SimulatedIntentChange {
            intent: "forward".to_owned(),
            held: true,
            correlation_id: 19,
        };

        let first = pending
            .admit(&mut order, producer, target, 3, 10, payload.clone(), None)
            .expect("first typed input is admitted");
        let second = pending
            .admit(&mut order, producer, target, 3, 11, payload, None)
            .expect("next-tick input is admitted");

        assert_eq!(first.sequence, 1);
        assert_eq!(second.sequence, 1);
        assert_eq!(pending.len(), 2);
        let due = pending.take_due(10);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].record().effective_tick, 10);
        assert_eq!(due[0].record().sequence, first.sequence);
        assert_eq!(pending.len(), 1);
        assert_eq!(pending.take_due(11)[0].record().sequence, second.sequence);
        assert!(pending.is_empty());
    }

    #[test]
    fn a_held_clock_keeps_one_write_of_each_input() {
        let mut pending = PendingSessionInputs::default();
        let mut order = lunco_control_core::SimulationInputOrderAllocator::default();
        let target = lunco_core::GlobalEntityId::from_raw(41);
        let mut write = |tick: u64, producer: u64, ports: &[(&str, f64)]| {
            pending
                .admit(
                    &mut order,
                    SessionInputProducer::DirectCommand {
                        producer_id: producer,
                    },
                    target,
                    7,
                    tick,
                    SessionInputPayload::PortInputWrites {
                        writes: ports
                            .iter()
                            .map(|(name, value)| ((*name).to_owned(), *value))
                            .collect(),
                        correlation_id: 1,
                    },
                    None,
                )
                .expect("a write is admitted however long its tick takes to come");
            pending.len()
        };
        assert_eq!(write(5, 1, &[("arm", 1.0)]), 1);
        for pass in 0..2 * super::MAX_PENDING_SESSION_INPUTS {
            assert_eq!(write(5, 1, &[("throttle", pass as f64)]), 2);
        }
        // Another producer, another tick and a write that covers only a part of
        // the earlier one are separate inputs.
        assert_eq!(write(5, 2, &[("throttle", 0.0)]), 3);
        assert_eq!(write(5, 1, &[("throttle", 0.5), ("steer", 0.5)]), 3);
        assert_eq!(write(5, 1, &[("steer", 0.25)]), 4);
        assert_eq!(write(6, 1, &[("steer", 0.0)]), 5);

        let due: Vec<_> = pending
            .take_due(5)
            .into_iter()
            .map(|input| match input.record.payload {
                SessionInputPayload::PortInputWrites { writes, .. } => writes,
                other => panic!("unexpected input {other:?}"),
            })
            .collect();
        assert_eq!(due[0], [("arm".to_owned(), 1.0)]);
        assert_eq!(due.last().unwrap(), &[("steer".to_owned(), 0.25)]);
        assert_eq!(due.len(), 4);
    }

    #[test]
    fn pending_session_inputs_reject_physical_frames_without_spending_order() {
        let mut pending = PendingSessionInputs::default();
        let mut order = lunco_control_core::SimulationInputOrderAllocator::default();
        let error = pending
            .admit(
                &mut order,
                SessionInputProducer::PhysicalController {
                    session_id: SessionId(7),
                },
                lunco_core::GlobalEntityId::from_raw(42),
                3,
                10,
                SessionInputPayload::PhysicalIntentFrame {
                    intent_ids: vec!["forward".to_owned()],
                },
                None,
            )
            .expect_err("physical frames enter at their consuming fixed tick");

        assert!(error.contains("cannot be deferred"));
        let next = order
            .assign_order(3, 10)
            .expect("rejected payload must not consume a sequence");
        assert_eq!(next.sequence, 1);
        assert!(pending.is_empty());
    }

    #[test]
    fn pending_session_inputs_reject_invalid_payloads_before_assigning_order() {
        let mut pending = PendingSessionInputs::default();
        let mut order = lunco_control_core::SimulationInputOrderAllocator::default();
        let invalid = pending
            .admit(
                &mut order,
                SessionInputProducer::DirectCommand { producer_id: 7 },
                lunco_core::GlobalEntityId::from_raw(42),
                3,
                10,
                SessionInputPayload::SimulatedIntentChange {
                    intent: "invented-intent".to_owned(),
                    held: true,
                    correlation_id: 9,
                },
                None,
            )
            .expect_err("unknown semantic intent is rejected at admission");

        assert!(invalid.contains("unknown semantic intent"));
        let next = order
            .assign_order(3, 10)
            .expect("rejected payload must not consume a sequence");
        assert_eq!(next.sequence, 1);
        assert!(pending.is_empty());
    }

    #[test]
    fn runtime_spawn_admission_retains_f64_pose_and_reserved_root_identity() {
        let mut pending = PendingSessionInputs::default();
        let mut order = lunco_control_core::SimulationInputOrderAllocator::default();
        let target = lunco_core::GlobalEntityId::from_raw(42);
        let active_frame = lunco_core::GlobalEntityId::from_raw(43);
        let spawned_root = pending
            .reserve_runtime_spawn_root_id(|_| false)
            .expect("session owner reserves one root identity");
        let position = [1.234_567_890_123, 20.000_000_000_007, -4.5];
        let rotation = Some([0.0, 0.0, 0.125, 0.992_156_741_649_221_5]);

        let admission = pending
            .admit(
                &mut order,
                SessionInputProducer::DirectCommand { producer_id: 7 },
                target,
                3,
                10,
                SessionInputPayload::RuntimeSpawn {
                    entry_id: "catalog-entry".to_owned(),
                    active_frame,
                    requested_position: position,
                    requested_rotation: rotation,
                    correlation_id: 19,
                    spawned_root,
                },
                None,
            )
            .expect("valid runtime spawn is admitted");

        assert_eq!(admission.sequence, 1);
        let duplicate = pending
            .admit(
                &mut order,
                SessionInputProducer::DirectCommand { producer_id: 7 },
                target,
                3,
                10,
                SessionInputPayload::RuntimeSpawn {
                    entry_id: "catalog-entry".to_owned(),
                    active_frame,
                    requested_position: position,
                    requested_rotation: rotation,
                    correlation_id: 20,
                    spawned_root,
                },
                None,
            )
            .expect_err("a root identity cannot be queued twice");
        assert!(duplicate.contains("already pending"));
        let due = pending.take_due(10);
        assert!(!pending.runtime_spawn_roots.contains(&spawned_root));
        let record = due[0].record();
        assert_eq!(record.target, target);
        assert_eq!(
            record.producer,
            SessionInputProducer::DirectCommand { producer_id: 7 }
        );
        assert_eq!(
            record.payload,
            SessionInputPayload::RuntimeSpawn {
                entry_id: "catalog-entry".to_owned(),
                active_frame,
                requested_position: position,
                requested_rotation: rotation,
                correlation_id: 19,
                spawned_root,
            }
        );
    }

    #[test]
    fn runtime_spawn_rejects_nonfinite_pose_without_consuming_order() {
        let mut pending = PendingSessionInputs::default();
        let mut order = lunco_control_core::SimulationInputOrderAllocator::default();
        let result = pending.admit(
            &mut order,
            SessionInputProducer::DirectCommand { producer_id: 7 },
            lunco_core::GlobalEntityId::from_raw(42),
            3,
            10,
            SessionInputPayload::RuntimeSpawn {
                entry_id: "catalog-entry".to_owned(),
                active_frame: lunco_core::GlobalEntityId::from_raw(43),
                requested_position: [f64::NAN, 0.0, 0.0],
                requested_rotation: None,
                correlation_id: 19,
                spawned_root: lunco_core::GlobalEntityId::from_raw(44),
            },
            None,
        );

        assert!(
            result
                .expect_err("non-finite pose is rejected")
                .contains("must be finite")
        );
        assert_eq!(
            order
                .assign_order(3, 10)
                .expect("rejected spawn must not consume a sequence")
                .sequence,
            1
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn runtime_spawn_rejects_rotation_with_unrepresentable_norm_without_consuming_order() {
        let mut pending = PendingSessionInputs::default();
        let mut order = lunco_control_core::SimulationInputOrderAllocator::default();
        let result = pending.admit(
            &mut order,
            SessionInputProducer::DirectCommand { producer_id: 7 },
            lunco_core::GlobalEntityId::from_raw(42),
            3,
            10,
            SessionInputPayload::RuntimeSpawn {
                entry_id: "catalog-entry".to_owned(),
                active_frame: lunco_core::GlobalEntityId::from_raw(43),
                requested_position: [0.0; 3],
                requested_rotation: Some([f64::MAX; 4]),
                correlation_id: 19,
                spawned_root: lunco_core::GlobalEntityId::from_raw(44),
            },
            None,
        );

        assert!(
            result
                .expect_err("overflowing quaternion norm is rejected")
                .contains("finite, nonzero magnitude")
        );
        assert_eq!(
            order
                .assign_order(3, 10)
                .expect("rejected spawn must not consume a sequence")
                .sequence,
            1
        );
        assert!(pending.is_empty());
    }

    #[test]
    fn session_input_commit_waits_while_simulation_is_paused() {
        use bevy::prelude::{App, FixedUpdate, MinimalPlugins, Mut, Time, Virtual};

        let mut app = App::new();
        app.add_plugins((MinimalPlugins, crate::LunCoCoreSessionPlugin));
        app.init_resource::<lunco_core_runtime::SimTick>()
            .init_resource::<lunco_control_core::SimulationInputOrderAllocator>();
        app.world_mut()
            .resource_mut::<lunco_core_runtime::SimTick>()
            .0 = 10;

        let mut coordinator = lunco_core::SceneTransitionCoordinator::default();
        let path = "paused-input-test.usda".to_owned();
        let root_prim = "/World".to_owned();
        assert_eq!(
            coordinator.admit(lunco_core::SceneTransitionRequest::load(
                path.clone(),
                root_prim.clone(),
            )),
            lunco_core::SceneTransitionAdmission::Admitted
        );
        coordinator.take_admitted().expect("admitted scene request");
        let generation = coordinator.start(lunco_core::SceneTransition::Load { path, root_prim });
        assert!(coordinator.complete(generation));
        app.insert_resource(coordinator);

        let target = lunco_core::GlobalEntityId::from_raw(42);
        app.world_mut().spawn(target);
        app.world_mut()
            .resource_mut::<SessionInputStream>()
            .begin(4)
            .expect("capture starts");
        app.world_mut()
            .resource_scope(|world, mut pending: Mut<PendingSessionInputs>| {
                let mut order =
                    world.resource_mut::<lunco_control_core::SimulationInputOrderAllocator>();
                pending
                    .admit(
                        &mut order,
                        SessionInputProducer::DirectCommand { producer_id: 7 },
                        target,
                        generation.get(),
                        10,
                        SessionInputPayload::SimulatedIntentChange {
                            intent: "action".to_owned(),
                            held: true,
                            correlation_id: 9,
                        },
                        None,
                    )
                    .expect("valid session input is admitted");
            });

        app.world_mut().resource_mut::<Time<Virtual>>().pause();
        app.world_mut().run_schedule(FixedUpdate);
        assert_eq!(app.world().resource::<PendingSessionInputs>().len(), 1);
        assert!(
            app.world()
                .resource::<SessionInputStream>()
                .records()
                .is_empty()
        );

        app.world_mut().resource_mut::<Time<Virtual>>().unpause();
        assert!(!app.world().resource::<Time<Virtual>>().is_paused());
        assert!(app.world().resource::<Time<Virtual>>().relative_speed_f64() > 0.0);
        app.world_mut().run_schedule(FixedUpdate);
        assert!(app.world().resource::<PendingSessionInputs>().is_empty());
        let records = app.world().resource::<SessionInputStream>().records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].effective_tick, 10);
    }

    #[test]
    fn a_new_capture_requires_explicit_disposal_of_previous_records() {
        let mut stream = SessionInputStream::default();
        stream.begin(2).expect("capture starts");
        let first_capture_id = stream.capture_id();
        assert_eq!(first_capture_id, Some(1));
        stream
            .append(physical_record(10, 1))
            .expect("record retained");
        stream.finish();

        assert!(stream.begin(2).is_err());
        stream.clear().expect("completed capture can be cleared");
        assert_eq!(stream.capture_id(), None);
        stream.begin(2).expect("new capture starts after clear");
        assert_eq!(stream.state(), SessionInputStreamState::Recording);
        assert_eq!(stream.capture_id(), Some(2));
    }

    #[test]
    fn empty_completed_or_failed_capture_requires_explicit_clear_before_restart() {
        let mut stream = SessionInputStream::default();
        stream.begin(2).expect("capture starts");
        stream.finish();
        assert!(stream.records().is_empty());
        assert!(
            stream
                .begin(2)
                .expect_err("empty completed capture still requires clear")
                .contains("must be cleared")
        );

        stream.clear().expect("completed capture can be cleared");
        stream.begin(2).expect("capture starts after clear");
        let mut invalid = physical_record(10, 1);
        invalid.target = lunco_core::GlobalEntityId::from_raw(0);
        stream
            .append(invalid)
            .expect_err("invalid identity fails the empty capture");
        assert_eq!(stream.state(), SessionInputStreamState::Failed);
        assert!(stream.records().is_empty());
        assert!(
            stream
                .begin(2)
                .expect_err("empty failed capture still requires clear")
                .contains("must be cleared")
        );

        stream.clear().expect("failed capture can be cleared");
        stream.begin(2).expect("capture restarts after clear");
        assert!(stream.is_recording());
    }
}

#[cfg(test)]
mod replicated_spawn_ownership_tests {
    use super::*;

    fn job(connection: Entity, host_twin: lunco_workspace::TwinId, gid: u64) -> ReplicatedSpawn {
        ReplicatedSpawn {
            connection,
            host_twin,
            gid,
            entry_id: "component".into(),
            position: DVec3::ZERO,
            rotation: DQuat::IDENTITY,
        }
    }

    #[test]
    fn queues_only_drain_for_their_live_connection_and_mount() {
        let mut world = World::new();
        let a = world.spawn_empty().id();
        let b = world.spawn_empty().id();
        let first = lunco_workspace::TwinId::new(1);
        let next = lunco_workspace::TwinId::new(2);
        let owner = ReplicatedSceneOwner {
            connection: b,
            host_twin: next,
            authority: "mounted".into(),
            root: std::path::PathBuf::new(),
            owns_mount: false,
        };
        let mut queue = PendingReplicatedSpawns::default();
        assert!(queue.admit(job(a, first, 11)));
        assert!(queue.admit(job(b, first, 12)));
        assert!(queue.admit(job(b, next, 13)));
        queue.retain_connection(b);
        queue.retire(b, first);
        assert!(!queue.admit(job(b, first, 14)));
        let ready = queue.drain_for(&owner);
        assert_eq!(ready.len(), 1);
        assert_eq!(ready[0].gid, 13);
        assert!(queue.is_empty());
    }

    #[test]
    fn future_mount_waits_until_its_admitted_scene_exists() {
        let mut world = World::new();
        let connection = world.spawn_empty().id();
        let first = lunco_workspace::TwinId::new(1);
        let next = lunco_workspace::TwinId::new(2);
        let mut owner = ReplicatedSceneOwner {
            connection,
            host_twin: first,
            authority: "mounted".into(),
            root: std::path::PathBuf::new(),
            owns_mount: false,
        };
        let mut queue = PendingReplicatedSpawns::default();
        assert!(queue.admit(job(connection, next, 1)));
        assert!(queue.drain_for(&owner).is_empty());
        assert!(!queue.is_empty());
        owner.host_twin = next;
        assert_eq!(queue.drain_for(&owner).len(), 1);
        queue.clear();
        assert!(queue.is_empty());
    }
}
