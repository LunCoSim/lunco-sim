//! Networking **codec + capture + apply + snapshots** — no lightyear
//! dependency. This is the transport-agnostic wire the lightyear adapter (this
//! same crate's `client`/`server`) drives. It lives behind the `networking`
//! feature; single-player builds (which omit `lunco-networking` entirely) never
//! compile or register it, so they carry no networking resources at all.
//!
//! Flow:
//! - **capture**: sequenced port controls consume co-simulation's committed
//!   receipts; other declared commands use `capture_command::<C>`, registered
//!   by [`DeclareChannelExt`]. On a client it
//!   reflect-serializes the command (symmetric with the apply path), rewrites
//!   local `Entity` refs → portable `GlobalEntityId` using the reflected command schema,
//!   wraps a [`Mutation`], and pushes onto [`SyncOutbox`]. Suppressed for
//!   wire-applied commands (echo guard) and in single-player.
//! - **apply** ([`apply_sync_command`]): an `On<SyncCommandEvent>` observer that
//!   authorizes (host only), dedupes by `OpId`, resolves ids, then triggers the
//!   typed command via reflection with [`SyncApplyGuard`] set so the capture
//!   observer doesn't echo it.
//! - **ferry**: `lunco-networking` drains [`SyncOutbox`] → lightyear messages and
//!   fills [`SyncInbox`] ← lightyear messages. [`drain_sync_inbox`] turns inbox
//!   entries into command triggers / snapshot applies / handshakes.
//! - **state**: [`gather_snapshot`] (host) emits changed transforms at a tunable
//!   HZ; clients apply them in `drain_sync_inbox`. Runtime spawns replicate with
//!   the host-allocated id via [`track_spawn_info`]'s catalog, from which the
//!   per-peer assembler (`assemble_and_send_snapshots`, `server.rs`) emits
//!   interest-scoped `Spawn`s.

use avian3d::prelude::{
    AngularVelocity, LinearVelocity, PhysicsSystems, Position, RigidBody, Rotation,
};
use bevy::ecs::reflect::ReflectEvent;
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use bevy::reflect::TypePath;
use bevy::reflect::serde::TypedReflectSerializer;
use big_space::prelude::{CellCoord, Grid};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};

use lunco_command_contracts::{Mutation, OpId, SessionId, SyncChannel};
use lunco_core::GlobalEntityId;
use lunco_core_runtime::SimTick;
use lunco_core_session::{
    AppliedInputSeq, LocalSession, NetReplicate, NetSpawn, NetworkRole, ReplicatedSpawn,
    SessionProfiles, SessionRegistry, SyncApplyGuard, authorize,
};
use lunco_embodiment_core::roles::EmbodimentCorePlugin;
use lunco_networking_core::session::SnapshotSample;
use lunco_spatial::ActivePhysicsFrame;

use lunco_api::executor::{
    authz_target_gids_value, globalize_command_ids_value, resolve_peer_command_ids_value,
};
use lunco_api_codec::{value_from_json, value_to_json};
use lunco_api_core::{ApiValue, api_value_from_serializable};
use lunco_celestial::ReferenceFrame;
use lunco_core::GlobalEntityIndex;
use lunco_doc_bevy::JournalResource;
use lunco_settings::{AppSettingsExt, SettingsSection};

// ── Wire payloads ─────────────────────────────────────────────────────────────

/// A command on the wire: its short type name (e.g. `"SetPorts"`) + the
/// reflect-serialized params as a **JSON string**, with `Entity` refs expressed as
/// `GlobalEntityId`s. The payload is JSON *text* (not a `serde_json::Value`) so the
/// envelope round-trips through the binary `bincode` codec — bincode is not
/// self-describing and cannot deserialize a `Value` (`deserialize_any`). The id
/// translation still operates on a parsed `Value`; this is just the wire form.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncCommand {
    pub type_name: String,
    pub data: String,
}

/// One entity's replicated physics pose (+ velocity), keyed by
/// [`GlobalEntityId`] raw `u64`.
///
/// Position and velocities are authoritative f64 Avian state expressed in the
/// semantic frame on the enclosing [`SnapshotMsg`]. A sender's private BigSpace
/// cell/local split and active precision grid never cross the wire. Rotation
/// crosses at the solver's own precision, an f32 unit quaternion.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SnapshotEntry {
    pub gid: u64,
    pub position_m: [f64; 3],
    /// Rotation in the batch frame: the solver's f32 unit quaternion
    /// `(x, y, z, w)`. A peer that takes a body over starts from this value, so
    /// it is not quantized.
    pub rotation: [f32; 4],
    /// Authoritative linear velocity (Avian f64) in the batch frame.
    #[serde(default)]
    pub lv: [f64; 3],
    /// Authoritative angular velocity (Avian f64) in the batch frame.
    #[serde(default)]
    pub av: [f64; 3],
    /// Highest input `seq` the host has applied for this gid (0 = none) — the
    /// reconcile ack for the owning client.
    #[serde(default)]
    pub last_input_seq: u32,
    /// How many physics steps, including this snapshot's, have integrated
    /// `last_input_seq` (0 = none). It places the snapshot on the owning
    /// client's own prediction timeline.
    #[serde(default)]
    pub input_steps: u32,
}

/// The per-body pose fingerprint used for change detection and per-peer send
/// diffing: `(position_bits, rotation_bits, last_input_seq, at_rest)`. One
/// constructor, [`pose_digest`], so `gather_snapshot`'s change key and
/// [`diff_peer_batch`]'s digest cannot drift apart (a field missing from one of
/// them = silently unsent updates).
pub type PoseDigest = ([u64; 3], [u32; 4], u32, bool);

/// The fingerprint of one snapshot entry. Of the velocity it keeps only whether
/// the body is at rest: a body that comes to rest is sent once more, so no peer
/// keeps extrapolating its last moving sample.
pub fn pose_digest(entry: &SnapshotEntry) -> PoseDigest {
    (
        entry.position_m.map(f64::to_bits),
        entry.rotation.map(f32::to_bits),
        entry.last_input_seq,
        entry.lv == [0.0; 3] && entry.av == [0.0; 3],
    )
}

/// One body's last send to one peer: its pose fingerprint and the host's real
/// time, in seconds, when it left.
pub type SentPose = (PoseDigest, f64);

/// A batch of changed transforms at a given sim tick (M2 state replication).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SnapshotMsg {
    pub scope: crate::scope::WireSceneScope,
    pub tick: u64,
    /// Shared semantic frame for every entry in this batch. Concrete BigSpace
    /// precision grids are process-local and are never serialized.
    pub frame: ReferenceFrame,
    pub entries: Vec<SnapshotEntry>,
}

fn snapshot_entry_in_frame(
    gid: u64,
    position: DVec3,
    rotation: DQuat,
    linear_velocity: DVec3,
    angular_velocity: DVec3,
    last_input_seq: u32,
    input_steps: u32,
    transform: lunco_spatial::coords::GridFrameTransform,
) -> SnapshotEntry {
    SnapshotEntry {
        gid,
        position_m: transform.transform_position(position).to_array(),
        rotation: transform.transform_rotation(rotation).as_quat().to_array(),
        lv: transform.transform_vector(linear_velocity).to_array(),
        av: transform.transform_vector(angular_velocity).to_array(),
        last_input_seq,
        input_steps,
    }
}

fn snapshot_sample_in_active_frame(
    entry: SnapshotEntry,
    tick: u64,
    transform: lunco_spatial::coords::GridFrameTransform,
) -> SnapshotSample {
    let position = transform.transform_position(DVec3::from_array(entry.position_m));
    let rotation = transform.transform_rotation(Quat::from_array(entry.rotation).as_dquat());
    SnapshotSample {
        gid: entry.gid,
        tick,
        t: position.as_vec3().to_array(),
        r: rotation.as_quat().to_array(),
        lv: transform
            .transform_vector(DVec3::from_array(entry.lv))
            .to_array(),
        av: transform
            .transform_vector(DVec3::from_array(entry.av))
            .to_array(),
        last_input_seq: entry.last_input_seq,
        input_steps: entry.input_steps,
        pos: position.to_array(),
    }
}

/// Host → clients: how wheel bodies turn about their axles at a sim tick. The
/// host does not replicate a wheel body, and a wheel that slips does not follow
/// from the pose and velocity of its vehicle.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct WheelSpinMsg {
    pub scope: crate::scope::WireSceneScope,
    pub tick: u64,
    pub wheels: Vec<WheelSpinEntry>,
}

/// One wheel's rate about its axle relative to the body that carries it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WheelSpinEntry {
    pub gid: u64,
    /// rad/s, at the solver's own precision for angular velocity.
    pub rate: f32,
}

/// A wheel's rate on the host and the replicated body that carries it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct HostWheelSpin {
    pub carrier: u64,
    pub rate: f32,
}

/// Host → clients: instantiate this catalog entry locally pinned to the
/// host-allocated id (M1 content-reconstruction).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SpawnReplicationMsg {
    /// Catalog spawn admission belongs to one exact host Twin mount.
    pub scope: crate::scope::WireSceneScope,
    pub gid: u64,
    pub entry_id: String,
    pub position: [f64; 3],
    pub rotation: [f64; 4],
}

/// Host → clients: the networked entity with this id was removed on the host;
/// despawn its local proxy. The inverse of [`SpawnReplicationMsg`] — without it a
/// host-side removal (Inspector delete, cosim teardown) leaves a frozen kinematic
/// ghost proxy pinned at its last replicated pose on every client, forever.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DespawnReplicationMsg {
    pub scope: crate::scope::WireSceneScope,
    pub gid: u64,
}

/// Current positional codec and ordered-control contract.
/// Bump for wire shape or semantics changes, including command input ordering.
/// Only this exact version may enter a session.
pub const WIRE_VERSION: u32 = 19;

fn validate_wire_version(version: u32) -> Result<(), String> {
    if version != WIRE_VERSION {
        return Err(format!(
            "wire version {version} is unsupported; expected {WIRE_VERSION}; session refused"
        ));
    }
    Ok(())
}

/// Host → a freshly-connected client: the **wire version**, the **server-assigned**
/// session id, the connection-bound journal author, and the current tick. The
/// session id and journal author are allocated by the server (the client cannot
/// pick or guess either — review H4/H5/S7).
///
/// The former `token` field is **gone** (review N6): it was stored by the client and
/// never read again by any code path. Authority is bound to the CONNECTION (the host
/// attributes every inbound envelope to the server-assigned session of the socket it
/// arrived on, never to a value from the wire), so the token proved nothing and only
/// made the security posture look stronger than it is. The host still issues a token
/// into its own `SessionRbac` — that one IS read, by `is_authorized`.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HandshakeMsg {
    pub session: u64,
    pub tick: u64,
    /// Canonical author used for entries this connection contributes to the journal.
    pub journal_author: String,
    /// Sender's [`WIRE_VERSION`]. A client whose value differs refuses the session.
    pub wire_version: u32,
}

/// Low-use resources bundled so [`drain_sync_inbox`] stays within Bevy's
/// 16-param ceiling: the per-command/-capability authorization policy registry,
/// what the users see, and the client's scenario-manifest stash.
///
/// (It no longer carries a client-side session-credential store: that resource was
/// deleted in review N6 — the client stored the handshake token and never read it
/// back, while authority is bound to the CONNECTION. See [`HandshakeMsg`].)
#[derive(bevy::ecs::system::SystemParam)]
pub struct InboundClientCtx<'w, 's> {
    scope: crate::scope::SceneScopeFacts<'w, 's>,
    application_journal: Res<'w, crate::scope::ApplicationJournalBinding>,
    command_policies: Res<'w, lunco_core_session::CommandPolicyRegistry>,
    // The Twin's own authorization rule, and the facts it is given.
    hooks: Res<'w, lunco_hooks::HookRegistry>,
    control_paths: Res<'w, lunco_core_session::ControlPathRegistry>,
    // What the users see: interest on the host, and the followed view.
    views: crate::user_view::UserViewInbox<'w, 's>,
    // Client-side stash of the host's scenario manifest (filled by the
    // `ScenarioManifest` arm). Bundled here for the same 16-arg-limit reason;
    // host-side arms are no-ops.
    scenario: crate::scenario_sync::ClientScenarioLifecycle<'w>,
    connection: Res<'w, lunco_core_session::ClientConnection>,
    // Client: records each host tick taken as the local simulation tick.
    timeline: ResMut<'w, lunco_core_runtime::SimulationTimeline>,
    // Client: what the host's programs published.
    session_values: ResMut<'w, lunco_core_session::SessionValues>,
    // Client: control actions awaiting the acknowledgement snapshots carry.
    unacked_control: ResMut<'w, UnackedControl>,
    // Client: the host's reported transport, followed by the time owner.
    transport_authority: ResMut<'w, lunco_time::TransportAuthority>,
    // Client: the requested rate and the status that names a slow host.
    transport: Res<'w, lunco_time::TimeTransport>,
    status: ResMut<'w, lunco_core_session::NetStatus>,
    // Phase-3 asset transfer queues (bundled for the same 16-arg reason). The
    // arms only enqueue; the actual work runs in `crate::scenario_sync` systems.
    // Client fills `incoming_chunks` (host arm is a no-op); host fills
    // `pending_asset_requests` (client arm is a no-op).
    pending_asset_requests: ResMut<'w, crate::scenario_sync::PendingAssetRequests>,
    // Host fills this from clients' `AssetOffer`s (imported assets to redistribute);
    // client arm is a no-op.
    pending_asset_offers: ResMut<'w, crate::scenario_sync::PendingAssetOffers>,
    // Client fills this from the host's `RunStatus` presence updates; host arm is
    // a no-op (it's the authoritative source).
    pending_run_status: ResMut<'w, PendingRunStatus>,
    journal_origins: ResMut<'w, crate::journal_plane::JournalIngressOrigins>,
    // Canonical application/local Twin journal. Host ingress requires immutable
    // transport provenance; a client Twin uses its separate scoped mirror.
    // `Option` permits minimal networking hosts without an authored journal.
    journal: Option<ResMut<'w, JournalResource>>,
    // Named-frame conversion for replicated poses: a sender's private grid
    // nesting never crosses the network boundary.
    frame_index: Res<'w, lunco_celestial_spatial_core::ReferenceFrameIndex>,
    active_physics_frame: Res<'w, ActivePhysicsFrame>,
    frame_parents: Query<'w, 's, &'static ChildOf>,
    frame_grids: Query<'w, 's, &'static Grid>,
    frame_spatial: Query<'w, 's, (Option<&'static CellCoord>, &'static Transform)>,
}

/// Host → clients: the authoritative who-owns-what map (`gid → session`).
/// Replaces the client's view of [`lunco_core_session::SessionRegistry`] so possession
/// is exclusive and synced across peers — clients refuse to possess an
/// already-owned vessel and drop control of one they've lost. Broadcast on
/// change over the reliable CommandBus.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OwnershipMsg {
    pub scope: crate::scope::WireSceneScope,
    /// `(gid, session)` pairs — the full current ownership table.
    pub entries: Vec<(u64, u64)>,
}

/// Host → clients: the authoritative mapping of session ID to username and color.
/// Broadcast on change over the reliable CommandBus.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProfilesMsg {
    pub entries: Vec<(u64, String, [u8; 3])>,
}

/// Build the `(session, name, color)` wire rows for a [`ProfilesMsg`] from the
/// authoritative [`SessionProfiles`], filling a deterministic per-session color
/// for any session that has no explicit one. Shared by the periodic broadcast and
/// the connect-time replay so the two can't drift.
pub fn profile_wire_entries(profiles: &SessionProfiles) -> Vec<(u64, String, [u8; 3])> {
    profiles
        .profiles
        .iter()
        .map(|(&s, n)| {
            let color = profiles
                .colors
                .get(&s)
                .copied()
                .unwrap_or_else(|| generate_user_color(s));
            (s, n.clone(), color)
        })
        .collect()
}

/// Host → clients presence: an experiment run's status advanced (Queued →
/// Running → Done/Failed). **Ephemeral** — rides the presence plane (LWW), NOT
/// the journal (that carries the experiment *definition*) nor the content plane
/// (that carries the *result* trajectory). Primitive-encoded so `lunco-networking`
/// needs no `lunco-experiments` dep; the assembly crate maps it to/from
/// `RunStatus`. `experiment_id` is the 16 UUID bytes.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunStatusMsg {
    pub scope: crate::scope::WireSceneScope,
    pub experiment_id: [u8; 16],
    /// 0=Pending 1=Queued 2=Running 3=Done 4=Failed 5=Cancelled.
    pub phase: u8,
    /// Current sim time (valid for `Running`).
    pub t_current: f64,
    /// Wall-clock ms (valid for `Done`).
    pub wall_time_ms: u64,
    /// Error message (for `Failed`; empty otherwise).
    pub error: String,
}

/// Client-side queue of host-sent run-status updates, drained by the assembly
/// crate into the local `ExperimentRegistry`. Host arm is a no-op (it's the
/// authoritative source). Mirrors the other `Pending*` inbox resources.
#[derive(Resource, Default)]
pub struct PendingRunStatus {
    pub entries: Vec<AdmittedRunStatus>,
}

#[derive(Clone, Debug)]
pub struct AdmittedRunStatus {
    pub owner: lunco_core_session::ReplicationOwner,
    pub message: RunStatusMsg,
}

impl PendingRunStatus {
    pub fn retire(&mut self, owner: &lunco_core_session::ReplicationOwner) {
        self.entries.retain(|entry| &entry.owner != owner);
    }
}

/// Set by any subsystem that just wrote new content into the shared twin (e.g. a
/// finished experiment result) to ask the host to rebuild + re-advertise the
/// scenario manifest **now**, so already-connected peers pull the new bytes this
/// tick instead of waiting for the next connect / twin event. Host-only consumer
/// (`service_manifest_rebuild_request`); a one-shot flag (reset on service).
/// The public seam that lets the assembly crate trigger a rebuild without
/// reaching into the private `server` module (`spawn_manifest_build` is internal).
#[derive(Resource, Default)]
pub struct RequestManifestRebuild(pub bool);

/// Everything that crosses the wire, tagged for reliable/unreliable routing by
/// the accompanying [`SyncChannel`]. `lunco-networking` (de)serializes these.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum SyncEnvelope {
    Command(Mutation<SyncCommand>),
    Snapshot(SnapshotMsg),
    Spawn(SpawnReplicationMsg),
    Handshake(HandshakeMsg),
    Ownership(OwnershipMsg),
    Profiles(ProfilesMsg),
    Ack(lunco_command_contracts::Ack),
    // Appended LAST on purpose: the bincode codec is positional, so inserting a
    // variant mid-enum shifts every later discriminant and breaks a version-skewed
    // peer (stale wasm bundle vs fresh host). Adding at the end leaves all existing
    // variants' discriminants unchanged; only peers that know `Despawn` use it.
    Despawn(DespawnReplicationMsg),
    /// Client → host, and host → the followers of that user: what a user sees.
    UserView(crate::user_view::UserViewMsg),
    // ── Scenario distribution (appended LAST; see `scenario` mod) ──────────
    // Same positional-bincode rule: appended after `UserView` so all prior
    // discriminants stay stable. A stale wasm client (no scenario support) vs a
    // fresh host simply doesn't send/handle these — the variants are ignored,
    // never shifted. Reserve all four now so Phase 3 (asset chunk transfer)
    // needs no further enum edit; the handlers land then.
    //
    // Host → client: the scenario manifest (CID-addressed assets + revision).
    ScenarioManifest(lunco_networking_scenario::ScenarioManifestMsg),
    // Client → host: "I'm missing these CIDs, send bytes" (Phase 3).
    AssetRequest(lunco_networking_scenario::AssetRequestMsg),
    // Host → client: one chunk of an asset's bytes (Phase 3).
    AssetChunk(lunco_networking_scenario::AssetChunkMsg),
    // Peer → host: "I already have this CID" dedupe hint (Phase 3+).
    AssetHave(lunco_networking_scenario::AssetHaveMsg),
    // Host → client: a Twin-journal entry (journal plane). Appended LAST (same
    // positional-codec rule): a stale peer that predates journal sync simply
    // never sends/handles it; prior discriminants stay put. Type owned by the
    // `journal_plane` module (the plane owns its wire shape).
    JournalEntry(crate::journal_plane::JournalEntryMsg),
    // Peer → host: an imported asset offered for redistribution (bidirectional
    // content ingest). Appended LAST (positional-codec rule).
    AssetOffer(lunco_networking_scenario::AssetOfferMsg),
    // Host → client: ephemeral experiment run-status (presence plane). Appended
    // LAST (positional-codec rule) — a stale peer never sends/handles it.
    RunStatus(RunStatusMsg),
    // Host → client: a CHUNK of the connect-time journal replay (review N5).
    // Appended LAST (positional-codec rule). One envelope per journal entry on a
    // reliable, unbounded-queue channel was the shape that put a 982-entry twin's
    // whole history into the send queue at connect — exactly when the client needs
    // its ownership/manifest frames. `replay_journal_chunks` (server.rs) meters
    // these out under a per-frame budget instead.
    JournalBatch(Vec<crate::journal_plane::JournalEntryMsg>),
    /// Host mount ended; discard its client-side admission and pending work.
    ScenarioWithdrawn {
        mount_id: u64,
    },
    /// Host → clients: the session's live transport.
    TimeTransport(TimeTransportMsg),
    /// Host → one client: the host did not apply a command that client sent.
    CommandRefused(CommandRefusedMsg),
    /// Host → clients: the coupled systems the host has paused.
    PausedSystems(PausedSystemsMsg),
    /// Host → clients: how the wheels of the vehicles in a peer's interest turn.
    WheelSpins(WheelSpinMsg),
    /// Host → clients: the joints that broke on the host.
    BrokenJoints(BrokenJointsMsg),
    /// Host → clients: the command inputs of the host's vessels.
    VesselInputs(VesselInputsMsg),
    /// Host → clients: the values the host's programs published.
    SessionValues(SessionValuesMsg),
    /// Host → clients: how far the host has simulated and how fast it does.
    HostPace(HostPaceMsg),
    /// Client → host: whose view the client wants to see.
    FollowUser(crate::user_view::FollowUserMsg),
    /// Host → one client: the next step of its sign-in with a wallet.
    SignIn(lunco_core_session::SignInReply),
    /// Host → clients: which of its models each program runs.
    ProgramModels(ProgramModelsMsg),
}

/// Host → the client that sent a command: the host did not apply it, and why.
/// A client applies its own commands optimistically, so this is how it learns
/// that the authority decided otherwise.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CommandRefusedMsg {
    pub op_id: OpId,
    /// Short type name of the refused command.
    pub command: String,
    pub reason: String,
}

/// Host → clients: every coupled system the host has paused
/// ([`lunco_core::SimulationObjectPaused`]), with the condition and the
/// explanation. The whole list, sent to a joining peer and on every change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PausedSystemsMsg {
    pub scope: crate::scope::WireSceneScope,
    pub systems: Vec<PausedSystemEntry>,
}

/// One paused coupled system and its members' stable identities, in order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PausedSystemEntry {
    pub condition: String,
    pub detail: String,
    pub members: Vec<u64>,
}

/// The paused systems of this world. Members paused for the same reason form
/// one system: the explanation names the object and its measurements.
pub fn paused_system_entries(
    paused: &Query<(&GlobalEntityId, &lunco_core::SimulationObjectPaused)>,
) -> Vec<PausedSystemEntry> {
    let mut systems = std::collections::BTreeMap::<(&str, &str), Vec<u64>>::new();
    for (gid, reason) in paused {
        systems
            .entry((&reason.condition, &reason.detail))
            .or_default()
            .push(gid.get());
    }
    systems
        .into_iter()
        .map(|((condition, detail), mut members)| {
            members.sort_unstable();
            PausedSystemEntry {
                condition: condition.to_owned(),
                detail: detail.to_owned(),
                members,
            }
        })
        .collect()
}

/// Host → clients: values the host's programs published for this scene. A joining
/// peer gets the whole set, afterwards everybody gets those that changed.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SessionValuesMsg {
    pub scope: crate::scope::WireSceneScope,
    pub values: std::collections::BTreeMap<String, lunco_telemetry_core::TelemetryValue>,
    /// Whether a value that is not in this message is gone.
    pub whole: bool,
}

/// Host → clients: every joint that broke on the host. The whole list, sent to a
/// joining peer and on every change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrokenJointsMsg {
    pub scope: crate::scope::WireSceneScope,
    /// The joints' stable identities, in order.
    pub joints: Vec<u64>,
}

/// Host → clients: which model runs in each program that has several. The whole
/// list, sent to a joining peer and on every change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProgramModelsMsg {
    pub scope: crate::scope::WireSceneScope,
    /// The program's stable identity, its running model and whether a person
    /// pinned that, in order of identity.
    pub programs: Vec<(u64, String, bool)>,
}

impl ProgramModelsMsg {
    pub fn of(
        scope: crate::scope::WireSceneScope,
        programs: &lunco_networking_core::session::ProgramsWithModels,
    ) -> Self {
        Self {
            scope,
            programs: lunco_networking_core::session::running_program_models(programs)
                .into_iter()
                .map(|(gid, running)| (gid, running.model, running.pinned))
                .collect(),
        }
    }
}

/// Host → clients: the present command inputs of replicated vessels, such as the
/// brake of one its driver has left. A joining peer gets every vessel; after that
/// each vessel is sent when an input of it changes.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VesselInputsMsg {
    pub scope: crate::scope::WireSceneScope,
    pub vessels: Vec<lunco_networking_core::session::VesselInputs>,
}

/// Host → clients: whether the session's simulation is playing and at what
/// multiple of real time. Sent to a joining peer and on every change. A client
/// follows it through [`lunco_time::TransportAuthority`]; a client's own
/// `SetTimeTransport` reaches the host as a command.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TimeTransportMsg {
    pub playing: bool,
    pub rate: f64,
}

impl TimeTransportMsg {
    pub fn of(transport: &lunco_time::TimeTransport) -> Self {
        Self {
            playing: transport.mode == lunco_time::TransportMode::Playing,
            rate: transport.rate,
        }
    }
}

/// Host → clients, several times a second while the host's simulation runs: the
/// simulated time it has reached and the rate it achieves, which is less than
/// the requested one on a host that cannot keep up. A lost report is replaced
/// by the next, so it rides the best-effort channel.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct HostPaceMsg {
    pub simulated_secs: f64,
    /// Simulated per real second; `None` until the host has measured it.
    pub achieved_rate: Option<f64>,
}

/// A client follows its host's transport from joining until leaving; every other
/// role decides its own.
fn bind_transport_authority(
    role: Res<NetworkRole>,
    mut authority: ResMut<lunco_time::TransportAuthority>,
) {
    let follows_host = *role == NetworkRole::Client;
    if authority.follows_host() != follows_host {
        *authority = if follows_host {
            lunco_time::TransportAuthority::host()
        } else {
            lunco_time::TransportAuthority::local()
        };
    }
}

// ── Resources (the contract `lunco-networking` touches) ───────────────────────

/// Outgoing envelopes awaiting ferry to the wire. Drained by `lunco-networking`;
/// stays empty when no adapter runs (single-player no-op).
#[derive(Resource, Default)]
pub struct SyncOutbox(pub Vec<(SyncChannel, SyncEnvelope)>);

/// Host: outgoing envelopes for one session each. Drained by `lunco-networking`
/// beside [`SyncOutbox`]; an entry for a session that has left is dropped.
#[derive(Resource, Default)]
pub struct SyncDirectOutbox(pub Vec<(SessionId, SyncChannel, SyncEnvelope)>);

/// Incoming envelopes from the wire, each tagged with the sender's session
/// (host uses this to attribute authority). Filled by `lunco-networking`.
#[derive(Resource, Default)]
pub struct SyncInbox {
    /// Client transport that filled these entries. Host messages use their
    /// authenticated sender SessionId and leave this client-only field absent.
    pub connection: Option<Entity>,
    pub entries: Vec<SyncInboxEntry>,
}

/// One decoded envelope pinned to the actual authenticated transport lifetime.
#[derive(Clone, Debug)]
pub struct SyncInboxEntry {
    pub sender: SessionId,
    pub connection: Entity,
    pub envelope: SyncEnvelope,
}

/// Tunable replication knobs (the user's "HZ + only-if-changed" ask).
#[derive(Resource, Clone, Debug)]
pub struct NetworkConfig {
    /// Snapshot send rate (Hz). Default 20.
    pub replication_hz: f32,
    /// Only include entities whose transform changed since the last snapshot.
    pub only_if_changed: bool,
    /// Which channel snapshots ride (default best-effort `ControlStream`).
    pub snapshot_channel: SyncChannel,
    /// Area-of-interest recompute rate (Hz). Interest changes slowly vs pose, so
    /// this runs far below `replication_hz`.
    pub interest_hz: f32,
    /// AOI **exit** radius over the enter radius, which is
    /// [`NetworkTimingSettings::view_range_m`]: a body already IN a peer's interest
    /// stays until it recedes past this multiple of it. The band is hysteresis: it
    /// stops a body hovering near the boundary from flapping in/out of interest every
    /// recompute (each flap is a re-baseline). The band must clear the fastest a body
    /// can travel between recomputes — `(exit − enter) ≥ v_max / interest_hz` — or a
    /// fast body laps the band in one tick and flaps anyway. Ownerless Dynamic bodies,
    /// which a client predicts locally (pushed rocks, balloons, cosim targets), are
    /// sent up to the exit radius from the start: dropping their authoritative stream
    /// silently desyncs the prediction.
    pub aoi_exit_ratio: f32,
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            replication_hz: 20.0,
            only_if_changed: true,
            snapshot_channel: SyncChannel::ControlStream,
            interest_hz: 5.0,
            aoi_exit_ratio: 1.5,
        }
    }
}

/// The timing of a session, which depends on the link between its peers. Stored
/// as the `network_timing` section of the settings file and read at startup.
#[derive(Resource, Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NetworkTimingSettings {
    /// Host: seconds without a packet from a client after which the host
    /// releases the controls that client holds. Shorter than the transport's
    /// connection timeout, so a vehicle does not drive on with the last input
    /// of a client that has gone silent.
    pub control_silence_secs: f64,
    /// Client: seconds between resends of its newest control action for an
    /// endpoint while the host has not acknowledged it.
    pub control_resend_secs: f64,
    /// Client: seconds after which it stops resending an unacknowledged control
    /// action and reports it.
    pub control_resend_window_secs: f64,
    /// Host: seconds after which a body's unchanged pose is sent to a peer
    /// again. The snapshot channel does not retransmit, so this is what
    /// delivers a resting body to a peer that lost its last sample or was not
    /// ready for it. Each body's period is spread up to half longer so a scene
    /// at rest does not refresh in one burst.
    pub snapshot_refresh_secs: f64,
    /// Host: distance in metres from what a peer sees up to which the host sends
    /// it the bodies that move. Farther away a body keeps its last place for that
    /// peer and leaps when the view comes near, so a world whose users cut
    /// between distant places sets this to its own size.
    pub view_range_m: f64,
}

impl Default for NetworkTimingSettings {
    fn default() -> Self {
        Self {
            control_silence_secs: 1.5,
            control_resend_secs: 0.1,
            control_resend_window_secs: 5.0,
            snapshot_refresh_secs: 2.0,
            view_range_m: 1000.0,
        }
    }
}

impl NetworkTimingSettings {
    /// Seconds each timing may take. The transport drops a connection it has
    /// not heard from for 5 s, so a longer silence limit would never apply.
    pub const CONTROL_SILENCE_RANGE: std::ops::RangeInclusive<f64> = 0.5..=4.5;
    pub const CONTROL_RESEND_RANGE: std::ops::RangeInclusive<f64> = 0.02..=2.0;
    pub const CONTROL_RESEND_WINDOW_RANGE: std::ops::RangeInclusive<f64> = 1.0..=60.0;
    pub const SNAPSHOT_REFRESH_RANGE: std::ops::RangeInclusive<f64> = 0.2..=60.0;
    /// Metres. The lower end still covers what a user on the ground drives into.
    pub const VIEW_RANGE: std::ops::RangeInclusive<f64> = 100.0..=1.0e7;
}

impl SettingsSection for NetworkTimingSettings {
    const KEY: &'static str = "network_timing";

    fn validate_section(&self) -> Result<(), String> {
        let within = |name: &str, value: f64, range: &std::ops::RangeInclusive<f64>| {
            if range.contains(&value) {
                Ok(())
            } else {
                Err(format!(
                    "{name} is {value}; it must be between {} and {} seconds",
                    range.start(),
                    range.end()
                ))
            }
        };
        within(
            "control_silence_secs",
            self.control_silence_secs,
            &Self::CONTROL_SILENCE_RANGE,
        )?;
        within(
            "control_resend_secs",
            self.control_resend_secs,
            &Self::CONTROL_RESEND_RANGE,
        )?;
        within(
            "control_resend_window_secs",
            self.control_resend_window_secs,
            &Self::CONTROL_RESEND_WINDOW_RANGE,
        )?;
        within(
            "snapshot_refresh_secs",
            self.snapshot_refresh_secs,
            &Self::SNAPSHOT_REFRESH_RANGE,
        )?;
        if !Self::VIEW_RANGE.contains(&self.view_range_m) {
            return Err(format!(
                "view_range_m is {}; it must be between {} and {} metres",
                self.view_range_m,
                Self::VIEW_RANGE.start(),
                Self::VIEW_RANGE.end()
            ));
        }
        if self.control_resend_window_secs <= self.control_resend_secs {
            return Err(format!(
                "control_resend_window_secs ({}) must be longer than control_resend_secs ({})",
                self.control_resend_window_secs, self.control_resend_secs
            ));
        }
        Ok(())
    }
}

/// Which run of [`gather_snapshot`] this is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GatherPass {
    /// After a physics step, at the replication rate.
    Step,
    /// Once after the simulation stopped, for the steps since the last gather.
    Stopped,
}

/// State [`gather_snapshot`] keeps across its runs.
#[derive(Resource, Default)]
pub struct SnapshotGather {
    /// Simulation time since the last gather.
    acc: f32,
    /// Pose and input ack last gathered per gid.
    last_sent: HashMap<u64, PoseDigest>,
    /// Gids now emitting a non-finite pose; warned once each, cleared on recovery.
    nonfinite_warned: HashSet<u64>,
    /// A physics step has run since the last gather.
    ungathered: bool,
}

fn stopped_with_ungathered_steps(
    state: Res<SnapshotGather>,
    time: Option<Res<Time<Virtual>>>,
) -> bool {
    state.ungathered && !lunco_time::simulation_is_running(time)
}

/// Host-side persistent replication state, populated by [`gather_snapshot`] and
/// consumed by the per-peer snapshot assembler (`assemble_and_send_snapshots`, B4
/// Phase 1). The key invariant is that `entries` holds the latest entry for
/// **every** live gid — not just this tick's changes — so the assembler can diff it
/// against each peer's last-sent digest (and seed a static-but-just-entered body with
/// its current pose). The assembler does the relevance + change decision per peer; it
/// does NOT consume `changed_this_tick` (kept only as a cheap global "moved this
/// tick" delta for observability).
#[derive(Resource, Default)]
pub struct ReplicationState {
    pub scope: Option<lunco_core_session::ReplicationScope>,
    /// Latest snapshot entry per live gid (overwritten every tick, pruned on despawn).
    pub entries: HashMap<u64, SnapshotEntry>,
    /// Latest turning rate per live wheel body, gathered with `entries`.
    pub wheel_spins: HashMap<u64, HostWheelSpin>,
    /// Semantic frame of `entries`. `None` means no valid physics-frame
    /// projection has been captured yet, so the assembler must send nothing.
    pub frame: Option<ReferenceFrame>,
    /// gids whose `(pos, rot, ack)` changed this tick (the `only_if_changed` delta).
    /// Global observability only — per-peer send decisions live in the assembler.
    pub changed_this_tick: HashSet<u64>,
    /// Spawn catalog (`entry_id` + position) per runtime-spawned `NetSpawn` gid, so the
    /// per-peer assembler can send a `Spawn` the instant a body enters a peer's interest
    /// (B4 Phase 2 — scoped spawn). Maintained by `track_spawn_info`, pruned on despawn.
    /// Scene/Twin entities (no `NetSpawn`) are absent here — clients already hold them
    /// via scene load — so they're pose-replicated but never wire-spawned.
    pub spawn_info: HashMap<u64, SpawnReplicationMsg>,
    /// Sim tick of the latest generation (stamped onto each assembled `SnapshotMsg`).
    pub tick: u64,
    /// Bumped once per `gather_snapshot` run. The assembler runs in `Update` (the
    /// ferry clock) while generation happens in `FixedPostUpdate`; edge-detecting on
    /// this counter makes the assembler send exactly once per new generation and skip
    /// the render-throttled frames in between (where `changed_this_tick` is stale).
    pub generation: u64,
}

/// Per-session area-of-interest set: the gids the host replicates to each connected
/// peer, computed by [`recompute_interest`] and consumed by the per-peer snapshot
/// assembler (B4 Phase 1). A peer not present here (or whose set lacks a gid) simply
/// receives no pose updates for that body — with soft-exit it freezes at its last
/// pose rather than despawning.
#[derive(Resource, Default)]
pub struct PeerInterest(pub HashMap<SessionId, HashSet<u64>>);

/// Host-side latest reported view per peer, from each client's
/// [`crate::user_view::UserViewMsg`]. Read by [`recompute_interest`] for FREE observers (possessing
/// peers use their vehicle position instead). Pruned when a session disconnects.
///
/// Kept in the frame it was reported in: a resting view is reported once a
/// second, and by then the Moon has moved tens of kilometres in the root frame.
#[derive(Resource, Default)]
pub struct ViewCenters(pub HashMap<SessionId, crate::user_view::WirePose>);

/// short type name → its declared [`SyncChannel`].
#[derive(Resource, Default)]
pub struct SyncChannelRegistry(pub HashMap<String, SyncChannel>);

/// Bounded set of recently-applied `(origin, OpId)` pairs for idempotent replay
/// rejection. Keying on `origin` (the source [`SessionId`]) as well as the raw
/// [`OpId`] is load-bearing: two distinct processes can legitimately mint the
/// same `OpId` value (the id generator is only disjoint *across* processes, not
/// globally collision-proof), so keying on `OpId` alone would drop a real
/// command from client B as a "duplicate" of client A's — silent data loss.
#[derive(Resource)]
pub struct SyncDedup {
    /// One replay window **per origin**. A single shared FIFO would let one chatty
    /// peer evict another peer's recent `op_id`s, shrinking each peer's effective
    /// replay protection to ~`cap`/N. A per-origin window gives every peer the full
    /// `cap` regardless of others' traffic. Memory tracks live sessions: the host
    /// drops a window via [`forget`](Self::forget) on disconnect.
    per_origin: HashMap<u64, PeerWindow>,
    cap: usize,
}

/// Bounded FIFO of seen `op_id`s for a single origin.
#[derive(Default)]
struct PeerWindow {
    seen: HashSet<u64>,
    order: VecDeque<u64>,
}

impl Default for SyncDedup {
    fn default() -> Self {
        Self {
            per_origin: HashMap::new(),
            cap: 8192,
        }
    }
}

impl SyncDedup {
    /// `true` if `(origin, op)` is new (apply it); `false` if already seen
    /// (drop). The same `op` from two different origins is **not** a duplicate.
    pub fn check_and_insert(&mut self, origin: SessionId, op: OpId) -> bool {
        let cap = self.cap;
        let w = self.per_origin.entry(origin.0).or_default();
        if !w.seen.insert(op.0) {
            return false;
        }
        w.order.push_back(op.0);
        if w.order.len() > cap {
            if let Some(old) = w.order.pop_front() {
                w.seen.remove(&old);
            }
        }
        true
    }

    /// Drop a disconnected origin's window so tracked memory follows live sessions
    /// (called by the host on client disconnect). A reconnecting session gets a
    /// fresh window; its `op_id`s restart from the new process's entropy anyway.
    pub fn forget(&mut self, origin: SessionId) {
        self.per_origin.remove(&origin.0);
    }
}

/// Fired by [`drain_sync_inbox`] for each inbound command; handled by
/// [`apply_sync_command`].
#[derive(Event, Debug, Clone)]
pub struct SyncCommandEvent {
    pub type_name: String,
    pub params: ApiValue,
    pub op_id: OpId,
    pub origin: SessionId,
}

// ── Channel declaration + capture ─────────────────────────────────────────────

/// Declare which [`SyncChannel`] a command type rides, and (unless `Local`)
/// register its capture path. Sequenced port controls capture committed owner
/// receipts; other commands capture the typed event. Called by `lunco-networking` for each
/// networked command (e.g. `SetPorts` → `ControlStream`, `AcquireControl` →
/// `CommandBus`). No-op-on-the-wire commands need not be declared.
pub trait DeclareChannelExt {
    fn declare_channel<C: Event + Reflect + TypePath>(&mut self, channel: SyncChannel)
    -> &mut Self;
}

impl DeclareChannelExt for App {
    fn declare_channel<C: Event + Reflect + TypePath>(
        &mut self,
        channel: SyncChannel,
    ) -> &mut Self {
        let name = C::short_type_path().to_string();
        if !self.world().contains_resource::<SyncChannelRegistry>() {
            self.init_resource::<SyncChannelRegistry>();
        }
        self.world_mut()
            .resource_mut::<SyncChannelRegistry>()
            .0
            .insert(name.clone(), channel);
        if channel != SyncChannel::Local && !is_sequenced_port_control(&name) {
            self.add_observer(capture_command::<C>);
        }
        self
    }
}

fn is_sequenced_port_control(type_name: &str) -> bool {
    matches!(type_name, "SetPorts" | "ReleasePort" | "ReleaseControl")
}

/// Client: the newest control action sent for each replicated endpoint, kept until
/// a snapshot acknowledges its sequence.
///
/// The control channel does not retransmit. While an endpoint is driven, every
/// tick's action replaces the one before it, so a lost action is superseded. The
/// last action of a burst has no successor: [`resend_unacked_control`] sends that
/// one again until the host acknowledges it. A resend is the same envelope, so the
/// host's [`SyncDedup`] absorbs every copy after the first.
#[derive(Resource, Default)]
pub struct UnackedControl {
    /// The connection the actions were sent on; another connection starts empty.
    connection: Option<Entity>,
    actions: HashMap<u64, UnackedAction>,
}

struct UnackedAction {
    seq: u32,
    channel: SyncChannel,
    envelope: SyncEnvelope,
    first_sent: f64,
    last_sent: f64,
}

impl UnackedControl {
    /// Stop resending `gid`'s action once the host has applied its sequence.
    /// The newest action carries the highest sequence this client issued, so a
    /// larger acknowledgement belongs to an earlier owner's stream.
    fn acknowledge(&mut self, gid: u64, applied_seq: u32) {
        if self
            .actions
            .get(&gid)
            .is_some_and(|action| action.seq == applied_seq)
        {
            self.actions.remove(&gid);
        }
    }

    /// Record `action` as `gid`'s newest on `connection`.
    fn track(&mut self, connection: Option<Entity>, gid: u64, action: UnackedAction) {
        if self.connection != connection {
            self.actions.clear();
            self.connection = connection;
        }
        self.actions.insert(gid, action);
    }

    /// Envelopes due for another send at `now`. Drops every action whose endpoint
    /// `owned` no longer reports, and every action older than `window_secs`; the
    /// latter are returned as `(gid, seq)` in the second list.
    fn due(
        &mut self,
        now: f64,
        resend_secs: f64,
        window_secs: f64,
        owned: impl Fn(u64) -> bool,
    ) -> (Vec<(SyncChannel, SyncEnvelope)>, Vec<(u64, u32)>) {
        let mut resend = Vec::new();
        let mut expired = Vec::new();
        self.actions.retain(|&gid, action| {
            if !owned(gid) {
                return false;
            }
            if now - action.first_sent >= window_secs {
                expired.push((gid, action.seq));
                return false;
            }
            if now - action.last_sent >= resend_secs {
                action.last_sent = now;
                resend.push((action.channel, action.envelope.clone()));
            }
            true
        });
        expired.sort_unstable();
        (resend, expired)
    }
}

/// Client: resend each endpoint's newest unacknowledged control action.
fn resend_unacked_control(
    role: Res<NetworkRole>,
    connection: Res<lunco_core_session::ClientConnection>,
    timing: Res<NetworkTimingSettings>,
    real: Res<Time<Real>>,
    local: Res<LocalSession>,
    registry: Res<SessionRegistry>,
    mut unacked: ResMut<UnackedControl>,
    mut outbox: ResMut<SyncOutbox>,
) {
    if unacked.actions.is_empty() {
        return;
    }
    if *role != NetworkRole::Client || unacked.connection != connection.0 {
        unacked.actions.clear();
        return;
    }
    let (resend, expired) = unacked.due(
        real.elapsed_secs_f64(),
        timing.control_resend_secs,
        timing.control_resend_window_secs,
        |gid| registry.owns(local.0, gid),
    );
    outbox.0.extend(resend);
    for (gid, seq) in expired {
        warn!(
            "[sync] host did not acknowledge control action {seq} for {gid} within {} s; resend stopped",
            timing.control_resend_window_secs
        );
    }
}

/// Replicate only an action accepted at the local co-simulation boundary.
/// The producer session and dense sequence are assigned by that owner.
fn capture_port_control(
    trigger: On<lunco_core_session::PortControlCommitted>,
    role: Res<NetworkRole>,
    local: Res<LocalSession>,
    entities: Res<GlobalEntityIndex>,
    channels: Res<SyncChannelRegistry>,
    connection: Res<lunco_core_session::ClientConnection>,
    real: Res<Time<Real>>,
    // Snapshots acknowledge control only for replicated bodies.
    replicated: Query<(), With<NetReplicate>>,
    mut unacked: ResMut<UnackedControl>,
    mut outbox: ResMut<SyncOutbox>,
) {
    if *role != NetworkRole::Client {
        return;
    }
    let receipt = trigger.event();
    if receipt.frame.producer != local.0 {
        return;
    }
    let Some(gid) = entities.id_of(receipt.target) else {
        warn!("[sync] committed control target has no stable API identity");
        return;
    };
    use lunco_core_session::PortControlAction;
    let (type_name, mut fields) = match &receipt.frame.action {
        PortControlAction::Writes(writes) => (
            "SetPorts",
            vec![(
                "writes",
                ApiValue::Array(
                    writes
                        .iter()
                        .map(|(name, value)| {
                            ApiValue::Array(vec![ApiValue::str(name), ApiValue::Float(*value)])
                        })
                        .collect(),
                ),
            )],
        ),
        PortControlAction::ReleasePort(name) => {
            ("ReleasePort", vec![("name", ApiValue::str(name))])
        }
        PortControlAction::ReleaseControl => ("ReleaseControl", Vec::new()),
    };
    fields.extend([
        ("target", ApiValue::UInt(gid.get())),
        ("seq", ApiValue::UInt(u64::from(receipt.frame.seq))),
        ("tick", ApiValue::UInt(receipt.frame.tick)),
        ("producer_id", ApiValue::Unit),
    ]);
    let Some(&channel) = channels.0.get(type_name) else {
        warn!("[sync] committed control command {type_name} has no declared channel");
        return;
    };
    let data = match value_to_json(&ApiValue::map(fields))
        .and_then(|value| serde_json::to_string(&value).map_err(|error| error.to_string()))
    {
        Ok(data) => data,
        Err(error) => {
            warn!("[sync] committed control encode failed: {error}");
            return;
        }
    };
    let mut mutation = Mutation::local(SyncCommand {
        type_name: type_name.to_owned(),
        data,
    });
    mutation.origin = local.0;
    let envelope = SyncEnvelope::Command(mutation);
    if replicated.contains(receipt.target) {
        let now = real.elapsed_secs_f64();
        unacked.track(
            connection.0,
            gid.get(),
            UnackedAction {
                seq: receipt.frame.seq,
                channel,
                envelope: envelope.clone(),
                first_sent: now,
                last_sent: now,
            },
        );
    }
    outbox.0.push((channel, envelope));
}

/// Global `On<C>` observer: serialize a locally-originated command and enqueue
/// it for the wire. **Client-only** — the host is authoritative and applies its
/// own commands directly (clients learn the result via snapshots), and a
/// standalone peer has no wire.
fn capture_command<C: Event + Reflect + TypePath>(
    trigger: On<C>,
    role: Res<NetworkRole>,
    guard: Res<SyncApplyGuard>,
    local: Res<LocalSession>,
    type_registry: Res<AppTypeRegistry>,
    entity_registry: Res<GlobalEntityIndex>,
    channels: Res<SyncChannelRegistry>,
    mut outbox: ResMut<SyncOutbox>,
) {
    // Only a pure client emits commands onto the wire.
    if *role != NetworkRole::Client {
        return;
    }
    // Echo guard: this command arrived from the wire; don't re-send it.
    if guard.is_from_sync() {
        return;
    }

    let cmd = trigger.event();
    let type_name = C::short_type_path().to_string();
    let channel = channels
        .0
        .get(&type_name)
        .copied()
        .unwrap_or(SyncChannel::CommandBus);

    // One registry read guard across both reflect passes (serialize + id-globalize)
    // — no need to drop and re-acquire the lock between them.
    let type_reg = type_registry.read();

    // Serialize through the SAME reflect path the apply side deserializes with.
    let mut data = {
        let serializer = TypedReflectSerializer::new(cmd.as_partial_reflect(), &type_reg);
        match api_value_from_serializable(&serializer) {
            Ok(v) => v,
            Err(e) => {
                warn!("[sync] capture serialize {type_name} failed: {e}");
                return;
            }
        }
    };
    // Local Entity refs (to_bits) → portable GlobalEntityId, driven by `C`'s
    // reflect schema. Fields tagged `#[sync_local]` (e.g. a possession's
    // `avatar`) are replaced with `Entity::PLACEHOLDER` inside the walker — a
    // local camera concern whose bits must never leak; wire control identity is
    // the session `origin`, not the avatar entity. No field-name special-casing.
    if let Err(error) = globalize_command_ids_value(
        &mut data,
        std::any::TypeId::of::<C>(),
        &type_reg,
        &entity_registry,
    ) {
        warn!("[sync] capture entity globalization for {type_name} failed: {error}");
        return;
    }
    drop(type_reg);
    // The authenticated peer session owns network producer identity.
    if is_control_command(&type_name)
        && let ApiValue::Map(fields) = &mut data
    {
        if let Some((_, value)) = fields.iter_mut().find(|(name, _)| name == "producer_id") {
            *value = ApiValue::Unit;
        }
    }

    // JSON is the network protocol representation; in-memory command events
    // retain the typed value and never carry serde_json::Value.
    let data = match value_to_json(&data)
        .and_then(|value| serde_json::to_string(&value).map_err(|error| error.to_string()))
    {
        Ok(data) => data,
        Err(error) => {
            warn!("[sync] capture wire encode for {type_name} failed: {error}");
            return;
        }
    };
    let mut mutation = Mutation::local(SyncCommand { type_name, data });
    mutation.origin = local.0;
    outbox.0.push((channel, SyncEnvelope::Command(mutation)));
}

// ── Apply ─────────────────────────────────────────────────────────────────────

/// Short type-paths of the state-producing control commands that the authority
/// gate ([`authorize`]) requires ownership for. The inbox drain sinks these to
/// the end of a frame's batch so a possession that arrives alongside them is
/// recorded first (see [`drain_sync_inbox`]).
fn is_control_command(type_name: &str) -> bool {
    matches!(type_name, "SetPorts" | "ReleasePort" | "ReleaseControl")
}

fn is_declared_wire_command(channels: &SyncChannelRegistry, type_name: &str) -> bool {
    matches!(
        channels.0.get(type_name),
        Some(SyncChannel::CommandBus | SyncChannel::ControlStream | SyncChannel::BulkData)
    )
}

/// Apply an inbound command through the *same* reflect-trigger path as a local /
/// HTTP command, with dedupe + authority + an echo guard.
pub fn apply_sync_command(
    trigger: On<SyncCommandEvent>,
    mut commands: Commands,
    type_registry: Res<AppTypeRegistry>,
    session_registry: Res<SessionRegistry>,
    rbac: Res<lunco_core_session::SessionRbac>,
    command_policies: Res<lunco_core_session::CommandPolicyRegistry>,
    // Empty unless a mission declares a blackout, so the gate is unchanged for
    // every app that never uses it.
    control_paths: Res<lunco_core_session::ControlPathRegistry>,
    hooks: Res<lunco_hooks::HookRegistry>,
    channels: Res<SyncChannelRegistry>,
    role: Res<NetworkRole>,
    mut dedup: ResMut<SyncDedup>,
    mut direct: ResMut<SyncDirectOutbox>,
) {
    let ev = trigger.event();
    // The channel registry is the authoritative wire surface. A forged type
    // name must not reach the reflection registry merely because that type is
    // present in the host process: undeclared and Local commands are local-only.
    // This check belongs on the host, where the untrusted envelope first becomes
    // an ECS event; the client trusts the host's already-filtered relay.
    if role.is_host() && !is_declared_wire_command(&channels, &ev.type_name) {
        warn!(
            "[sync] rejected undeclared/local wire command '{}' from {}",
            ev.type_name, ev.origin
        );
        direct.0.push(command_refusal(
            ev.origin,
            ev.op_id,
            &ev.type_name,
            "this command does not travel between peers".to_owned(),
        ));
        return;
    }
    // Host authorizes against ownership; a client trusts the host. The dedupe
    // slot is claimed AFTER this gate (below): a rejected command must not burn
    // its `(origin, op_id)`, or a later legitimately-authorized retry of the
    // same op (e.g. after the sender gains ownership) would be dropped as a
    // duplicate forever.
    if role.is_host() {
        // The gid to authorize against is the command's `#[authz_target]`
        // field (schema-driven), read from the raw global-gid wire params —
        // no hardcoded field name.
        let target_gids = {
            let type_reg = type_registry.read();
            match type_reg.get_with_short_type_path(&ev.type_name) {
                Some(registration) => {
                    match authz_target_gids_value(&ev.params, registration.type_id(), &type_reg) {
                        Ok(target_gids) => target_gids,
                        Err(error) => {
                            warn!(
                                "[sync] rejected malformed authorization target for '{}': {error}",
                                ev.type_name
                            );
                            direct.0.push(command_refusal(
                                ev.origin,
                                ev.op_id,
                                &ev.type_name,
                                format!("malformed authorization target: {error}"),
                            ));
                            return;
                        }
                    }
                }
                None => Vec::new(),
            }
        };
        let authorization = if target_gids.is_empty() {
            authorize(
                &hooks,
                &session_registry,
                &rbac,
                &command_policies,
                &control_paths,
                ev.origin,
                &ev.type_name,
                None,
            )
        } else {
            target_gids.iter().try_for_each(|target_gid| {
                authorize(
                    &hooks,
                    &session_registry,
                    &rbac,
                    &command_policies,
                    &control_paths,
                    ev.origin,
                    &ev.type_name,
                    Some(*target_gid),
                )
            })
        };
        if let Err(reject) = authorization {
            // Inputs and the release of a vehicle travel on different channels, so
            // the last inputs may arrive after the sender's control has ended.
            // They act on nothing and are no refusal of anything the user asked.
            if channels.0.get(&ev.type_name) == Some(&SyncChannel::ControlStream)
                && target_gids
                    .iter()
                    .any(|gid| !session_registry.owns(ev.origin, *gid))
            {
                debug!(
                    "[sync] dropped {} from {}: it no longer controls {target_gids:?}",
                    ev.type_name, ev.origin
                );
                return;
            }
            // Diagnostic: show the gid the command targets, who (if anyone) the
            // host thinks owns it, and the full ownership table — so a drive
            // rejected despite a successful possession reveals whether it's a
            // target/possession gid mismatch (articulated root vs clicked link)
            // or an empty/stale ownership table (registry desync).
            let owners = target_gids
                .iter()
                .map(|gid| (*gid, session_registry.owner_of(*gid)))
                .collect::<Vec<_>>();
            warn!(
                "[sync] rejected {} from {}: {:?} | target_gids={:?} target_owners={:?} owners={:?}",
                ev.type_name,
                ev.origin,
                reject,
                target_gids,
                owners,
                session_registry.snapshot(),
            );
            direct.0.push(command_refusal(
                ev.origin,
                ev.op_id,
                &ev.type_name,
                reject.to_string(),
            ));
            return;
        }
    }
    if !dedup.check_and_insert(ev.origin, ev.op_id) {
        return; // duplicate (Reject::Duplicate, silently absorbed)
    }

    let SyncCommandEvent {
        type_name,
        params,
        op_id,
        origin,
    } = ev.clone();

    commands.queue(move |world: &mut World| {
        let Err(reason) = trigger_wire_command(world, &type_name, params, origin) else {
            return;
        };
        warn!("[sync] command '{type_name}' from {origin} was not applied: {reason}");
        // A client applies what the host relays and answers nobody.
        if world.resource::<NetworkRole>().is_host() {
            world
                .resource_mut::<SyncDirectOutbox>()
                .0
                .push(command_refusal(origin, op_id, &type_name, reason));
        }
    });
}

/// Client: tell this peer's user that the host did not apply their command.
fn report_refused_command(
    trigger: On<lunco_core_session::CommandRefusedByHost>,
    mut refused: ResMut<lunco_core_session::RefusedCommands>,
    mut commands: Commands,
) {
    let refusal = trigger.event();
    warn!(
        "[sync] the host refused {}: {}",
        refusal.command, refusal.reason
    );
    refused.record(refusal);
    commands.trigger(lunco_notifications_core::ShowNotification {
        text: format!("The host refused {}: {}", refusal.command, refusal.reason),
        kind: "warn".to_owned(),
        secs: 0.0,
    });
}

/// Host: answer the session whose request a program of the host refused.
fn answer_refused_request(
    trigger: On<lunco_core_session::PeerRequestRefused>,
    mut direct: ResMut<SyncDirectOutbox>,
) {
    let refused = trigger.event();
    direct.0.push(command_refusal(
        refused.session,
        OpId::new(),
        &refused.action,
        refused.reason.clone(),
    ));
}

/// Host: answer the session that signs in with a wallet, and no other.
fn answer_sign_in(
    trigger: On<lunco_core_session::AnswerSignIn>,
    mut direct: ResMut<SyncDirectOutbox>,
) {
    let answer = trigger.event();
    direct.0.push((
        answer.session,
        SyncChannel::CommandBus,
        SyncEnvelope::SignIn(answer.reply.clone()),
    ));
}

/// The host's answer to the session whose command it did not apply.
fn command_refusal(
    origin: SessionId,
    op_id: OpId,
    command: &str,
    reason: String,
) -> (SessionId, SyncChannel, SyncEnvelope) {
    (
        origin,
        SyncChannel::CommandBus,
        SyncEnvelope::CommandRefused(CommandRefusedMsg {
            op_id,
            command: command.to_owned(),
            reason,
        }),
    )
}

/// Ask the Twin's `rbac.authorize` rule once more when a remote session reaches
/// beyond the authored controls of a vehicle (its [`ControlBinding`]): it wants to
/// control something without any, or to write or release a port that they do not name. The
/// rule sees `capability::CONTROL_ANYTHING` or `capability::WRITE_ANY_PORT`; without
/// a rule everything stays allowed, as before.
///
/// [`ControlBinding`]: lunco_control_core::ControlBinding
fn authorize_beyond_controls(
    world: &World,
    command: &dyn PartialReflect,
    type_name: &str,
    origin: SessionId,
) -> Result<(), String> {
    use lunco_core_session::capability::{CONTROL_ANYTHING, WRITE_ANY_PORT};
    let unreadable = || format!("the target of {type_name} cannot be read");
    let (target, written, capability) =
        if type_name == lunco_control_core::AcquireControl::short_type_path() {
            let command =
                lunco_control_core::AcquireControl::from_reflect(command).ok_or_else(unreadable)?;
            (command.target, Vec::new(), CONTROL_ANYTHING)
        } else if type_name == lunco_core_session::commands::ClaimControl::short_type_path() {
            let command = lunco_core_session::commands::ClaimControl::from_reflect(command)
                .ok_or_else(unreadable)?;
            (command.target, Vec::new(), CONTROL_ANYTHING)
        } else if type_name == lunco_cosim_core::commands::SetPorts::short_type_path() {
            let command = lunco_cosim_core::commands::SetPorts::from_reflect(command)
                .ok_or_else(unreadable)?;
            let names = command.writes.into_iter().map(|(name, _)| name).collect();
            (command.target, names, WRITE_ANY_PORT)
        } else if type_name == lunco_cosim_core::commands::ReleasePort::short_type_path() {
            let command = lunco_cosim_core::commands::ReleasePort::from_reflect(command)
                .ok_or_else(unreadable)?;
            (command.target, vec![command.name], WRITE_ANY_PORT)
        } else {
            return Ok(());
        };
    let controls = world.get::<lunco_control_core::ControlBinding>(target);
    if controls.is_some_and(|controls| {
        written
            .iter()
            .all(|name| controls.ports().any(|port| port == name))
    }) {
        return Ok(());
    }
    let gid = world.get::<GlobalEntityId>(target).map(|gid| gid.get());
    let owns = gid.is_some_and(|gid| world.resource::<SessionRegistry>().owns(origin, gid));
    lunco_core_session::authorize_policy(
        world.resource::<lunco_hooks::HookRegistry>(),
        world.resource::<lunco_core_session::SessionRbac>(),
        world.resource::<lunco_core_session::ControlPathRegistry>(),
        origin,
        capability,
        gid,
        owns,
    )
    .map_err(|reject| reject.to_string())
}

/// Trigger one admitted wire command through the reflect path of a local
/// command, under the network origin. `Err` says why it was not applied: it
/// could not be built, or its handler rejected or failed it.
fn trigger_wire_command(
    world: &mut World,
    type_name: &str,
    mut params: ApiValue,
    origin: SessionId,
) -> Result<(), String> {
    let registry = world.resource::<AppTypeRegistry>().clone();
    let type_reg = registry.read();
    let registration = type_reg
        .get_with_short_type_path(type_name)
        .ok_or("unknown command type")?;
    let reflect_event = registration
        .data::<ReflectEvent>()
        .ok_or("the command type has no ReflectEvent")?;
    // Wire gids → local Entity bits, driven by the command's schema. Mirrors
    // the capture side's `globalize_command_ids`.
    resolve_peer_command_ids_value(
        &mut params,
        registration.type_id(),
        &type_reg,
        world.resource::<GlobalEntityIndex>(),
    )
    .map_err(|error| format!("entity identities do not resolve: {error}"))?;
    let reflected = lunco_api::deserialize_command_params_value(params, registration, &type_reg)
        .map_err(|error| format!("invalid parameters: {error}"))?;
    if world.resource::<NetworkRole>().is_host() {
        authorize_beyond_controls(world, reflected.as_ref(), type_name, origin)?;
    }
    let command_id = world
        .get_resource_or_init::<lunco_api::executor::ApiIdCounter>()
        .next_id();
    // Guard set → the capture observer for this command suppresses the echo,
    // and possession skips local camera-bind for a remote origin. Nothing
    // between set and clear returns early.
    let previous_command = world.resource::<lunco_core::ActiveCommandId>().clone();
    world
        .resource_mut::<lunco_core::ActiveCommandId>()
        .set_with_origin(
            command_id,
            Some(lunco_core::CommandOrigin::Network { session_id: origin }),
        );
    world.resource_mut::<SyncApplyGuard>().0 = Some(origin);
    reflect_event.trigger(world, reflected.as_ref(), &type_reg);
    world.resource_mut::<SyncApplyGuard>().0 = None;
    *world.resource_mut::<lunco_core::ActiveCommandId>() = previous_command;
    // A handler may leave its work, and with it the outcome, to queued commands.
    world.flush();
    // The handler's outcome is read here and nowhere else. A pending outcome
    // stays with the executor that settles it.
    let mut results = world.resource_mut::<lunco_core::CommandResults>();
    match results.get(command_id) {
        Some(lunco_core::CommandOutcome::Rejected(_) | lunco_core::CommandOutcome::Failed(_)) => {
            match results.take(command_id) {
                Some(lunco_core::CommandOutcome::Rejected(reject)) => Err(reject.to_string()),
                Some(lunco_core::CommandOutcome::Failed(message)) => Err(message),
                _ => Ok(()),
            }
        }
        Some(lunco_core::CommandOutcome::Succeeded(_)) => {
            results.take(command_id);
            Ok(())
        }
        Some(lunco_core::CommandOutcome::Pending) | None => Ok(()),
    }
}

// ── Inbox drain (commands / snapshots / spawns / handshake) ───────────────────

/// Host capability gate for inbound envelopes keyed by a well-known capability
/// (`lunco_core_session::capability::*`), such as the journal plane
/// (`JournalEdit`, who may change shared authored content). The host drops such an
/// envelope from a sender lacking the capability's role.
///
/// Returns whether the arm should keep processing: always on a client, which
/// trusts the host's decisions, and on the host if the sender has the role.
///
/// The required role comes from the shared [`CommandPolicyRegistry`], exactly like
/// that of a reflected command in [`authorize`]. A capability absent from it
/// resolves to [`CommandPolicy::OPEN`], so any authenticated peer passes; a
/// deployment tightens one by registering or overriding its policy, or with the
/// Twin's `rbac.authorize` rule, which is asked here as it is for a command.
#[inline]
fn authed_for_capability(
    role: &NetworkRole,
    rbac: &lunco_core_session::SessionRbac,
    policies: &lunco_core_session::CommandPolicyRegistry,
    hooks: &lunco_hooks::HookRegistry,
    paths: &lunco_core_session::ControlPathRegistry,
    sender: SessionId,
    capability: &str,
) -> bool {
    if !role.is_host() {
        return true;
    }
    rbac.is_authorized(sender, policies.policy_for(capability).min_role)
        && lunco_core_session::authorize_policy(hooks, rbac, paths, sender, capability, None, false)
            .is_ok()
}

#[allow(clippy::too_many_arguments)]
pub fn drain_sync_inbox(
    mut inbox: ResMut<SyncInbox>,
    mut commands: Commands,
    role: Res<NetworkRole>,
    mut local: ResMut<LocalSession>,
    mut ctx: InboundClientCtx,
    mut tick: ResMut<SimTick>,
    mut registry: ResMut<SessionRegistry>,
    rbac: Res<lunco_core_session::SessionRbac>,
    mut profiles: ResMut<SessionProfiles>,
    // Resolves a replicated `Despawn`'s gid back to its local proxy entity (O(1)).
    entities: Res<GlobalEntityIndex>,
) {
    if *role == NetworkRole::Standalone
        || (*role == NetworkRole::Client
            && (ctx.connection.0.is_none() || inbox.connection != ctx.connection.0))
    {
        inbox.entries.clear();
        return;
    }
    let current_scope = ctx.scope.client_scope(
        ctx.connection.0,
        ctx.scenario.scene.0.as_ref(),
        ctx.scenario.remote.host_twin,
    );
    let retry_scene = ctx.scenario.deferred.needs_retry(current_scope);
    if inbox.entries.is_empty() && !retry_scene {
        return;
    }
    let mut drained = std::mem::take(&mut inbox.entries);
    if *role == NetworkRole::Client {
        drained.retain(|entry| Some(entry.connection) == ctx.connection.0);
    }
    if *role == NetworkRole::Client && ctx.scenario.handshake.0 != ctx.connection.0 {
        if !drained
            .iter()
            .any(|entry| matches!(entry.envelope, SyncEnvelope::Handshake(_)))
        {
            inbox.entries = drained;
            return;
        }
        drained.sort_by_key(|entry| {
            if matches!(entry.envelope, SyncEnvelope::Handshake(_)) {
                0
            } else {
                1
            }
        });
    }
    if *role == NetworkRole::Client && retry_scene {
        drained.splice(0..0, ctx.scenario.deferred.take(current_scope));
    }
    // Order within a frame: possession/structural commands BEFORE control commands.
    // Only sort when a control command is actually present — otherwise every entry
    // keys to 0 (the common case: a batch of snapshots) and the sort is pure
    // overhead. The stable sort preserves arrival order among equal keys.
    let has_control = drained.iter().any(|entry| {
        matches!(&entry.envelope, SyncEnvelope::Command(m) if is_control_command(&m.payload.type_name))
    });
    if has_control {
        drained.sort_by_key(|entry| match &entry.envelope {
            SyncEnvelope::Command(m) if is_control_command(&m.payload.type_name) => 1u8,
            _ => 0,
        });
    }
    for SyncInboxEntry {
        sender,
        connection: ingress_connection,
        envelope: env,
    } in drained
    {
        if *role == NetworkRole::Client && Some(ingress_connection) != ctx.connection.0 {
            warn!("[net] rejected envelope from a replaced connection");
            continue;
        }
        let envelope_scope = match &env {
            SyncEnvelope::Ownership(message) => Some(message.scope),
            SyncEnvelope::JournalEntry(message) => Some(message.scope),
            SyncEnvelope::JournalBatch(messages) => messages.first().map(|message| message.scope),
            SyncEnvelope::RunStatus(message) => Some(message.scope),
            SyncEnvelope::PausedSystems(message) => Some(message.scope),
            SyncEnvelope::BrokenJoints(message) => Some(message.scope),
            SyncEnvelope::ProgramModels(message) => Some(message.scope),
            SyncEnvelope::VesselInputs(message) => Some(message.scope),
            SyncEnvelope::SessionValues(message) => Some(message.scope),
            _ => None,
        };
        if *role == NetworkRole::Client {
            if let Some(wire) = envelope_scope {
                let current = ctx.scope.client_scope(
                    ctx.connection.0,
                    ctx.scenario.scene.0.as_ref(),
                    ctx.scenario.remote.host_twin,
                );
                let owner = crate::scope::internal_scope(wire);
                if owner.is_none() || owner != current {
                    let pending = match (ctx.connection.0, owner) {
                        (
                            Some(connection),
                            Some(lunco_core_session::ReplicationScope::Twin(twin)),
                        ) => !ctx.scenario.spawns.is_retired(connection, twin),
                        _ => false,
                    };
                    if pending {
                        if let Err(error) = ctx.scenario.deferred.admit(SyncInboxEntry {
                            sender,
                            connection: ingress_connection,
                            envelope: env,
                        }) {
                            error!("[net] {error}; disconnecting");
                            commands.trigger(lunco_core_session::commands::LeaveServer {});
                        }
                    } else {
                        warn!("[net] rejected scene message from a retired or mismatched owner");
                    }
                    continue;
                }
            }
        }
        match env {
            SyncEnvelope::Command(m) => {
                let wire_value: serde_json::Value = match serde_json::from_str(&m.payload.data) {
                    Ok(value) => value,
                    Err(error) => {
                        warn!(
                            "[sync] malformed command payload for '{}': {error}",
                            m.payload.type_name
                        );
                        continue;
                    }
                };
                let params = match value_from_json(&wire_value) {
                    Ok(value) => value,
                    Err(error) => {
                        warn!(
                            "[sync] unsupported command payload for '{}': {error}",
                            m.payload.type_name
                        );
                        continue;
                    }
                };
                commands.trigger(SyncCommandEvent {
                    op_id: m.id,
                    origin: sender,
                    type_name: m.payload.type_name,
                    params,
                });
            }
            SyncEnvelope::Snapshot(s) => {
                // Authority: only the host produces snapshots; clients adopt them.
                // The host must never ingest a client-sent Snapshot into its own
                // `IncomingSnapshots` (it would let a client move host-authoritative
                // bodies). Same guard the Despawn arm enforces.
                if role.is_host() {
                    continue;
                }
                // Adopt host simulation clock (keeps remote interpolation in sync).
                let current = ctx.scope.client_scope(
                    ctx.connection.0,
                    ctx.scenario.scene.0.as_ref(),
                    ctx.scenario.remote.host_twin,
                );
                if crate::scope::internal_scope(s.scope) != current || current.is_none() {
                    continue;
                }
                if tick.0 < s.tick {
                    ctx.timeline.adopt_tick(&mut tick, SimTick(s.tick));
                }
                let Some(source_grid) = ctx.frame_index.resolve(s.frame) else {
                    error_once!(
                        "snapshot references absent or ambiguous semantic frame {:?}; dropping batch",
                        s.frame
                    );
                    continue;
                };
                let Some(frame_transform) = lunco_spatial::coords::grid_transform_between_grids(
                    source_grid,
                    ctx.active_physics_frame.0,
                    &ctx.frame_parents,
                    &ctx.frame_grids,
                    &ctx.frame_spatial,
                ) else {
                    error_once!(
                        "cannot project snapshot frame {:?} into local ActivePhysicsFrame {:?}; dropping batch",
                        s.frame,
                        ctx.active_physics_frame.0
                    );
                    continue;
                };
                for entry in s.entries {
                    ctx.unacked_control
                        .acknowledge(entry.gid, entry.last_input_seq);
                    ctx.scenario
                        .snapshots
                        .0
                        .push(snapshot_sample_in_active_frame(
                            entry,
                            s.tick,
                            frame_transform,
                        ));
                }
            }
            SyncEnvelope::WheelSpins(message) => {
                // Authority: only the host reports how its wheels turn. Like a
                // snapshot, a report for another scene is dropped, not kept.
                if role.is_host() {
                    continue;
                }
                let current = ctx.scope.client_scope(
                    ctx.connection.0,
                    ctx.scenario.scene.0.as_ref(),
                    ctx.scenario.remote.host_twin,
                );
                if current.is_none() || crate::scope::internal_scope(message.scope) != current {
                    continue;
                }
                ctx.scenario.prediction.adopt_wheel_spins(
                    ctx.timeline.seconds_at(SimTick(message.tick)),
                    message
                        .wheels
                        .into_iter()
                        .map(|wheel| (wheel.gid, f64::from(wheel.rate))),
                );
            }
            SyncEnvelope::Spawn(spawn) => {
                // Authority: only the host spawns replicated entities; clients apply.
                // Without this guard any client could push an arbitrary catalog spawn
                // pinned to an attacker-chosen gid (`apply_replicated_spawns` is not
                // role-gated), colliding with an existing GlobalEntityId and corrupting
                // registry resolution / snapshot routing / despawn. Mirror Despawn.
                if role.is_host() {
                    continue;
                }
                if entities
                    .resolve(&GlobalEntityId::from_raw(spawn.gid))
                    .is_some()
                {
                    warn!(
                        "[net] Spawn rejected: gid {} already exists in registry",
                        spawn.gid
                    );
                    continue;
                }
                let Some(connection) = ctx.connection.0 else {
                    continue;
                };
                let Some(lunco_core_session::ReplicationScope::Twin(host_twin)) =
                    crate::scope::internal_scope(spawn.scope)
                else {
                    warn!("[net] Spawn rejected: catalog spawn requires a live host Twin owner");
                    continue;
                };
                let admitted = ctx.scenario.spawns.admit(ReplicatedSpawn {
                    connection,
                    host_twin,
                    gid: spawn.gid,
                    entry_id: spawn.entry_id,
                    position: DVec3::from_array(spawn.position),
                    rotation: DQuat::from_array(spawn.rotation).normalize(),
                });
                if !admitted {
                    warn!("[net] Spawn rejected: retired host Twin owner");
                }
            }
            SyncEnvelope::Despawn(d) => {
                // Authority: only the host removes entities; clients apply. The
                // host already despawned locally (that's what emitted this), so it
                // ignores any inbound Despawn (a client can't despawn host state).
                if !role.is_host() {
                    // Cancel a still-queued spawn for this gid: a Spawn followed by a
                    // Despawn that lands before `apply_replicated_spawns` instantiates
                    // the proxy would otherwise be a no-op below and leave a permanent
                    // ghost once the proxy is later created.
                    if let (
                        Some(connection),
                        Some(lunco_core_session::ReplicationScope::Twin(owner)),
                    ) = (ctx.connection.0, crate::scope::internal_scope(d.scope))
                    {
                        ctx.scenario.spawns.cancel_for(connection, owner, d.gid);
                    }
                    let current = ctx.scope.client_scope(
                        ctx.connection.0,
                        ctx.scenario.scene.0.as_ref(),
                        ctx.scenario.remote.host_twin,
                    );
                    if crate::scope::internal_scope(d.scope) != current || current.is_none() {
                        continue;
                    }
                    // O(1) gid→entity via the canonical registry (the same map the
                    // render path resolves), not a linear scan of every gid'd entity.
                    if let Some(proxy) = entities.resolve(&GlobalEntityId::from_raw(d.gid)) {
                        commands.entity(proxy).try_despawn();
                    }
                }
            }
            SyncEnvelope::Handshake(h) => {
                if !role.is_host() {
                    // Require the exact codec and ordered-control contract
                    // before admitting this connection's state or commands.
                    if let Err(message) = validate_wire_version(h.wire_version) {
                        error!("[net] {message}");
                        commands.trigger(lunco_core_session::commands::LeaveServer {});
                        break;
                    }
                    ctx.scenario.handshake.0 = ctx.connection.0;
                    local.0 = SessionId(h.session);
                    ctx.timeline.adopt_tick(&mut tick, SimTick(h.tick));
                    if let Some(journal) = ctx.journal.as_ref() {
                        let author = lunco_twin_journal::AuthorId::new(h.journal_author.clone());
                        if let Err(e) = journal.rebind_local_author(author) {
                            error!("[journal-plane] could not rebind offline entries at join: {e}");
                            commands.trigger(lunco_core_session::commands::LeaveServer {});
                            ctx.scenario.handshake.0 = None;
                            break;
                        }
                    }
                    info!("[net] handshake accepted: assigned session={}", h.session);
                }
            }
            SyncEnvelope::Ownership(o) => {
                // Clients adopt the host's authoritative who-owns-what table.
                if !role.is_host() {
                    if let Some(lost) = lunco_core_session::adopt_host_authority(
                        &mut registry,
                        local.0,
                        o.entries.into_iter().map(|(g, s)| (g, SessionId(s))),
                    ) {
                        commands.trigger(lost);
                    }
                }
            }
            SyncEnvelope::Profiles(p) => {
                if !role.is_host() {
                    profiles.profiles.clear();
                    profiles.colors.clear();
                    for (session_id, name, color) in p.entries {
                        profiles.profiles.insert(session_id, name);
                        profiles.colors.insert(session_id, color);
                    }
                }
            }
            SyncEnvelope::Ack(_) => { /* MVP is optimistic; acks unused */ }
            SyncEnvelope::CommandRefused(refused) => {
                // Authority: only the host decides what is applied.
                if role.is_host() {
                    continue;
                }
                commands.trigger(lunco_core_session::CommandRefusedByHost {
                    command: refused.command,
                    reason: refused.reason,
                });
            }
            SyncEnvelope::SignIn(reply) => {
                // Authority: only the host accepts a wallet.
                if !role.is_host() {
                    commands.trigger(lunco_core_session::SignInAnswered(reply));
                }
            }
            SyncEnvelope::PausedSystems(message) => {
                // Authority: only the host pauses an object of the session.
                if role.is_host() {
                    continue;
                }
                let systems = message
                    .systems
                    .into_iter()
                    .map(|system| lunco_networking_core::session::HostPausedSystem {
                        condition: system.condition,
                        detail: system.detail,
                        members: system.members,
                    })
                    .collect();
                ctx.scenario.prediction.adopt_host_pauses(systems);
            }
            SyncEnvelope::BrokenJoints(message) => {
                // Authority: only the host decides that a joint broke.
                if role.is_host() {
                    continue;
                }
                ctx.scenario
                    .prediction
                    .adopt_host_broken_joints(message.joints);
            }
            SyncEnvelope::ProgramModels(message) => {
                // Authority: only the host decides which model runs.
                if role.is_host() {
                    continue;
                }
                ctx.scenario.prediction.adopt_host_program_models(
                    message
                        .programs
                        .into_iter()
                        .map(|(gid, model, pinned)| {
                            (gid, lunco_cosim_core::RunningProgramModel { model, pinned })
                        })
                        .collect(),
                );
            }
            SyncEnvelope::VesselInputs(message) => {
                // Authority: only the host commits a vessel's inputs.
                if role.is_host() {
                    continue;
                }
                ctx.scenario.prediction.adopt_host_inputs(message.vessels);
            }
            SyncEnvelope::SessionValues(message) => {
                // Authority: only the host publishes session values.
                if role.is_host() {
                    continue;
                }
                for changed in ctx.session_values.adopt(message.values, message.whole) {
                    commands.trigger(changed);
                }
            }
            SyncEnvelope::TimeTransport(report) => {
                // Authority: only the host reports the session transport.
                if role.is_host() {
                    continue;
                }
                match lunco_time::TransportAuthority::host_reported(report.playing, report.rate) {
                    Ok(authority) => *ctx.transport_authority = authority,
                    Err(detail) => warn!("[net] rejected host time transport: {detail}"),
                }
            }
            SyncEnvelope::HostPace(report) => {
                // Authority: only the host reports the session's pace.
                if role.is_host() {
                    continue;
                }
                let requested = ctx.transport.rate;
                ctx.scenario.prediction.adopt_host_pace(
                    report.simulated_secs,
                    report.achieved_rate,
                    requested,
                );
                let share = report
                    .achieved_rate
                    .map(|achieved| achieved / requested)
                    .filter(|share| *share < lunco_networking_core::host_pace::KEEPS_UP);
                if ctx.status.host_rate_share != share {
                    ctx.status.host_rate_share = share;
                }
            }
            SyncEnvelope::UserView(message) => {
                if role.is_host() {
                    ctx.views.receive_on_host(sender, local.0, message);
                } else {
                    ctx.views.adopt(&message);
                }
            }
            SyncEnvelope::FollowUser(message) => {
                // Only the host sends views on.
                if role.is_host() {
                    ctx.views.follow(sender, message);
                }
            }
            // ── Scenario distribution ───────────────────────────────────────
            // Phase 1: the client stashes the host's manifest; the host ignores
            // any client-sent manifest (only the host publishes the scenario).
            // Phase 3 wires AssetRequest/AssetChunk/AssetHave handlers; until
            // then they're recognized-but-no-op so the wire enum is exhaustive
            // and the reserved discriminants stay stable for a future host.
            SyncEnvelope::ScenarioManifest(m) => {
                if !role.is_host() {
                    let incoming_rev = m.revision;
                    // Dedupe on the WHOLE manifest, not `revision` alone: a
                    // scenario swap can keep byte-identical assets (⇒ identical
                    // Merkle `revision`) while changing `scenario_id` /
                    // `default_scene` / `name`. Keying only on `revision` would
                    // silently drop that swap and leave the client on the old
                    // scenario (Phase 4 would auto-load the wrong entry scene).
                    let is_new = ctx.scenario.remote.manifest.as_ref() != Some(&m);
                    if is_new {
                        let Some(connection) = ctx.connection.0 else {
                            continue;
                        };
                        if m.mount_id == 0 {
                            warn!("[net] manifest rejected: missing host Twin owner");
                            continue;
                        }
                        if ctx
                            .scenario
                            .spawns
                            .is_retired(connection, lunco_workspace::TwinId::new(m.mount_id))
                        {
                            warn!("[net] manifest rejected: retired host Twin owner");
                            continue;
                        }
                        info!(
                            "[net] scenario manifest received: {} assets, revision={:x?}",
                            m.assets.len(),
                            &incoming_rev[..4]
                        );
                        if let Err(error) = ctx.scenario.replace_manifest(
                            &mut commands,
                            connection,
                            lunco_workspace::TwinId::new(m.mount_id),
                            m,
                        ) {
                            warn!("[net] scenario manifest rejected: {error}");
                            continue;
                        }
                        // Phase 3 will emit AssetRequest for missing CIDs here.
                        // Phase 4 will trigger the scene load once assets land.
                    }
                }
            }
            SyncEnvelope::ScenarioWithdrawn { mount_id } => {
                if *role == NetworkRole::Client {
                    let owner = lunco_workspace::TwinId::new(mount_id);
                    if let Some(connection) = ctx.connection.0 {
                        ctx.scenario.spawns.retire(connection, owner);
                    }
                    if ctx.scenario.remote.host_twin == Some(owner) {
                        ctx.scenario.withdraw(&mut commands);
                    }
                }
            }
            SyncEnvelope::AssetRequest(req) => {
                // Host queues the request (keyed on the TRUSTED connection-bound
                // sender, never a wire-supplied id) for the off-thread
                // `serve_asset_requests`. Clients ignore inbound requests — only
                // the host serves scenario bytes.
                if role.is_host() && !req.missing.is_empty() {
                    ctx.pending_asset_requests.0.push((sender, req.missing));
                }
            }
            SyncEnvelope::AssetChunk(chunk) => {
                // Client queues the chunk for `reassemble_asset_chunks`. The host
                // never ingests inbound chunks (it's the sole byte source).
                if !role.is_host() {
                    ctx.scenario.incoming.0.push(chunk);
                }
            }
            SyncEnvelope::AssetHave(_) => {
                // Phase 3+: host skips streaming an asset the peer already has.
            }
            SyncEnvelope::AssetOffer(offer) => {
                // Bidirectional ingest: a client imported an asset into the shared
                // twin. Only the host ingests — it writes the (CID-verified) bytes
                // and rebuilds/re-advertises the manifest so every peer fetches it.
                //
                // RBAC: gated on the `AssetOffer` capability exactly like the
                // journal plane gates `JournalEdit` — this is the content-plane
                // write path into the shared twin, so a read-only viewer (or any
                // role below the deployment's threshold) must not be able to
                // plant bytes. Open-sandbox by default; tighten via
                // `set_override("AssetOffer", …)`. Size-capped so one unchunked
                // offer can't balloon host memory (see MAX_ASSET_OFFER_BYTES).
                if role.is_host() && !offer.data.is_empty() {
                    if !authed_for_capability(
                        &role,
                        &rbac,
                        &ctx.command_policies,
                        &ctx.hooks,
                        &ctx.control_paths,
                        sender,
                        lunco_core_session::capability::ASSET_OFFER,
                    ) {
                        warn!("[net] rejected asset offer from unauthorized session {sender}");
                    } else if offer.data.len() > crate::scenario_sync::MAX_ASSET_OFFER_BYTES {
                        warn!(
                            "[net] rejected oversized asset offer from {sender}: {} bytes (cap {})",
                            offer.data.len(),
                            crate::scenario_sync::MAX_ASSET_OFFER_BYTES
                        );
                    } else {
                        ctx.pending_asset_offers.0.push((sender, offer));
                    }
                }
            }
            SyncEnvelope::JournalEntry(msg) => {
                // Route to the journal plane (bidirectional). BOTH roles merge
                // the inbound entry via `append_remote`: a client mirrors the
                // host's edits; the host merges each client's edits, from which
                // its `broadcast_journal_entries` then relays them to the other
                // clients (host = fan-out hub). Idempotent, so echoes are no-ops.
                //
                // RBAC: the host first authorizes the sender against the
                // `JournalEdit` capability (resolved from `CommandPolicyRegistry`,
                // like any command) — a read-only viewer, or any role below the
                // deployment's threshold, is rejected so it can't mutate the
                // shared authored content. Open-sandbox by default (Observer
                // floor); tighten via `set_override("JournalEdit", …)`. Clients
                // skip the gate (`authed_for_capability` returns true off-host):
                // they trust the host's already-authorized, relayed entries.
                if !authed_for_capability(
                    &role,
                    &rbac,
                    &ctx.command_policies,
                    &ctx.hooks,
                    &ctx.control_paths,
                    sender,
                    lunco_core_session::capability::JOURNAL_EDIT,
                ) {
                    warn!(
                        "[journal-plane] rejected journal edit from unauthorized session {sender}"
                    );
                } else if let Some(journal) = ctx.journal.as_ref() {
                    if let Some(scope) = if role.is_host() {
                        ctx.scope
                            .host_journal_scope(journal, &ctx.application_journal)
                    } else {
                        ctx.scope.client_journal_scope(
                            ctx.connection.0,
                            ctx.scenario.scene.0.as_ref(),
                            ctx.scenario.remote.host_twin,
                            journal,
                            &ctx.application_journal,
                        )
                    } {
                        let admitted = if role.is_host() {
                            if let Some(owner) = ctx.scope.host_owner(ingress_connection) {
                                match ctx.journal_origins.admit(
                                    journal,
                                    &msg,
                                    lunco_twin_journal::AuthorId::new(
                                        crate::journal_plane::author_for_session(sender),
                                    ),
                                    owner,
                                ) {
                                    Ok(id) => Some(id),
                                    Err(error) => {
                                        warn!("[journal-plane] journal edit rejected: {error}");
                                        None
                                    }
                                }
                            } else {
                                warn!(
                                    "[journal-plane] journal edit rejected: no admitted runtime owner"
                                );
                                None
                            }
                        } else if *role == NetworkRole::Client
                            && matches!(scope, lunco_core_session::ReplicationScope::Twin(_))
                        {
                            ctx.connection.0.and_then(|connection| {
                                ctx.scenario.journal.apply(
                                    &msg,
                                    scope,
                                    connection,
                                    journal.local_author(),
                                )
                            })
                        } else {
                            crate::journal_plane::apply_inbound_entry(journal, &msg, scope)
                        };
                        let _ = admitted;
                    }
                }
            }
            SyncEnvelope::RunStatus(msg) => {
                // Presence: the host's experiment run advanced. Only a client
                // consumes (the host is the authoritative source); the assembly
                // crate drains `PendingRunStatus` into its ExperimentRegistry.
                if *role == NetworkRole::Client {
                    let Some(owner) = ctx.scope.client_owner(
                        ctx.connection.0,
                        ctx.scenario.scene.0.as_ref(),
                        ctx.scenario.remote.host_twin,
                    ) else {
                        warn!("[net] run status rejected: no admitted runtime owner");
                        continue;
                    };
                    if msg.phase > 5 || (msg.phase == 2 && !msg.t_current.is_finite()) {
                        warn!("[net] run status rejected: invalid phase or running time");
                        continue;
                    }
                    ctx.pending_run_status.entries.push(AdmittedRunStatus {
                        owner,
                        message: msg,
                    });
                }
            }
            SyncEnvelope::JournalBatch(msgs) => {
                // Chunked connect-time replay (review N5) — identical semantics to
                // `JournalEntry`, N entries per envelope. Same capability gate: a
                // batch is not a way around `JournalEdit`.
                if !authed_for_capability(
                    &role,
                    &rbac,
                    &ctx.command_policies,
                    &ctx.hooks,
                    &ctx.control_paths,
                    sender,
                    lunco_core_session::capability::JOURNAL_EDIT,
                ) {
                    warn!(
                        "[journal-plane] rejected journal batch ({} entries) from unauthorized \
                         session {sender}",
                        msgs.len()
                    );
                } else if let Some(journal) = ctx.journal.as_ref() {
                    for msg in &msgs {
                        if let Some(scope) = if role.is_host() {
                            ctx.scope
                                .host_journal_scope(journal, &ctx.application_journal)
                        } else {
                            ctx.scope.client_journal_scope(
                                ctx.connection.0,
                                ctx.scenario.scene.0.as_ref(),
                                ctx.scenario.remote.host_twin,
                                journal,
                                &ctx.application_journal,
                            )
                        } {
                            let admitted = if role.is_host() {
                                if let Some(owner) = ctx.scope.host_owner(ingress_connection) {
                                    match ctx.journal_origins.admit(
                                        journal,
                                        msg,
                                        lunco_twin_journal::AuthorId::new(
                                            crate::journal_plane::author_for_session(sender),
                                        ),
                                        owner,
                                    ) {
                                        Ok(id) => Some(id),
                                        Err(error) => {
                                            warn!(
                                                "[journal-plane] journal replay rejected: {error}"
                                            );
                                            None
                                        }
                                    }
                                } else {
                                    warn!(
                                        "[journal-plane] journal replay rejected: no admitted runtime owner"
                                    );
                                    None
                                }
                            } else if *role == NetworkRole::Client
                                && matches!(scope, lunco_core_session::ReplicationScope::Twin(_))
                            {
                                ctx.connection.0.and_then(|connection| {
                                    ctx.scenario.journal.apply(
                                        msg,
                                        scope,
                                        connection,
                                        journal.local_author(),
                                    )
                                })
                            } else {
                                crate::journal_plane::apply_inbound_entry(journal, msg, scope)
                            };
                            let _ = admitted;
                        }
                    }
                }
            }
        }
    }
}

// ── State replication (host → clients) ────────────────────────────────────────

#[derive(bevy::ecs::system::SystemParam)]
pub struct HostReplicationFacts<'w, 's> {
    role: Res<'w, NetworkRole>,
    scope: crate::scope::SceneScopeFacts<'w, 's>,
    wheels: Query<
        'w,
        's,
        (
            &'static GlobalEntityId,
            &'static lunco_core_session::WheelAxle,
            &'static Rotation,
            &'static AngularVelocity,
            Has<avian3d::prelude::Sleeping>,
            Has<avian3d::prelude::RigidBodyDisabled>,
        ),
        // A wheel body that is replicated itself carries its turning.
        Without<NetReplicate>,
    >,
    carriers:
        Query<'w, 's, (&'static GlobalEntityId, &'static AngularVelocity), With<NetReplicate>>,
}

impl HostReplicationFacts<'_, '_> {
    /// How every wheel body on a replicated carrier turns now. A sleeping or
    /// disabled wheel stands still, whatever velocity its component retains.
    /// A non-finite rate is left out; the bodies' own poses report the fault.
    fn wheel_spins(&self) -> HashMap<u64, HostWheelSpin> {
        self.wheels
            .iter()
            .filter_map(|(gid, wheel, rotation, angular, sleeping, disabled)| {
                let (carrier, carrier_angular) = self.carriers.get(wheel.carrier).ok()?;
                let rate = if sleeping || disabled {
                    0.0
                } else {
                    lunco_networking_core::wheel_spin::relative_rate(
                        rotation.0.as_dquat() * wheel.axle,
                        angular.0.as_dvec3(),
                        carrier_angular.0.as_dvec3(),
                    ) as f32
                };
                rate.is_finite().then_some((
                    gid.get(),
                    HostWheelSpin {
                        carrier: carrier.get(),
                        rate,
                    },
                ))
            })
            .collect()
    }
}

/// Host: at the configured HZ, emit a snapshot of changed networked transforms.
pub fn gather_snapshot(
    In(pass): In<GatherPass>,
    owner: HostReplicationFacts,
    config: Res<NetworkConfig>,
    time: Res<Time>,
    tick: Res<SimTick>,
    mut state: ResMut<SnapshotGather>,
    // `ResMut` for the prune at the bottom: the ack watermarks are keyed by gid and
    // gids are never reused, so without it the map grows by one slot per despawned
    // vessel forever on a long-lived host (review N1, failure C).
    mut applied: ResMut<AppliedInputSeq>,
    active_physics_frame: Res<ActivePhysicsFrame>,
    frame_index: Res<lunco_celestial_spatial_core::ReferenceFrameIndex>,
    q_frame_parents: Query<&ChildOf>,
    q_frames: Query<&ReferenceFrame>,
    q_grids: Query<&Grid>,
    q_grid_spatial: Query<(Option<&CellCoord>, &Transform)>,
    q: Query<
        (
            &GlobalEntityId,
            Option<&LinearVelocity>,
            Option<&AngularVelocity>,
            Option<&Position>,
            Option<&Rotation>,
            Has<avian3d::prelude::Sleeping>,
            Has<avian3d::prelude::RigidBodyDisabled>,
        ),
        With<NetReplicate>,
    >,
    // B4 Phase 1: persistent per-gid state + this-tick delta. The per-peer assembler
    // (`assemble_and_send_snapshots`, in `server.rs`) reads this and does the actual
    // targeted wire send — `gather_snapshot` no longer touches `SyncOutbox`/`All`.
    mut repl: ResMut<ReplicationState>,
) {
    if !owner.role.is_host() {
        return;
    }
    let SnapshotGather {
        acc,
        last_sent,
        nonfinite_warned,
        ungathered,
    } = &mut *state;
    let Some(scope) = owner.scope.host_scene_scope() else {
        repl.scope = None;
        *ungathered = false;
        return;
    };
    if repl.scope != Some(scope) {
        repl.entries.clear();
        repl.spawn_info
            .retain(|_, spawn| crate::scope::internal_scope(spawn.scope) == Some(scope));
        last_sent.clear();
        repl.scope = Some(scope);
    }
    if pass == GatherPass::Step {
        // This pass runs after the physics step of every fixed tick, so an
        // input recorded since the previous tick was first integrated by this
        // step.
        applied.stamp_integrated(tick.0);
        *acc += time.delta_secs();
        *ungathered = true;
        if *acc < 1.0 / config.replication_hz.max(1.0) {
            return;
        }
    }
    *acc = 0.0;
    *ungathered = false;

    let Some(frame) = lunco_celestial::inherited_reference_frame(
        active_physics_frame.0,
        &q_frame_parents,
        &q_frames,
    ) else {
        error_once!(
            "ActivePhysicsFrame {:?} has no semantic ReferenceFrame ancestor; refusing to replicate private grid coordinates",
            active_physics_frame.0
        );
        return;
    };
    let Some(canonical_grid) = frame_index.resolve(frame) else {
        error_once!(
            "ActivePhysicsFrame semantic frame {frame:?} is absent or ambiguous; refusing snapshot generation"
        );
        return;
    };
    let Some(frame_transform) = lunco_spatial::coords::grid_transform_between_grids(
        active_physics_frame.0,
        canonical_grid,
        &q_frame_parents,
        &q_grids,
        &q_grid_spatial,
    ) else {
        error_once!(
            "cannot project ActivePhysicsFrame {:?} into canonical {frame:?}; refusing snapshot generation",
            active_physics_frame.0
        );
        return;
    };
    if repl.frame != Some(frame) {
        // Numeric coordinates are not comparable across semantic frames. Force
        // every peer's next digest to be a fresh baseline after a frame change.
        last_sent.clear();
        repl.entries.clear();
        repl.frame = Some(frame);
    }
    repl.changed_this_tick.clear();
    // Fresh generation: the assembler edge-detects this to send exactly once per
    // gather, skipping the (render-throttled) `Update` frames where no new pose exists.
    repl.generation = repl.generation.wrapping_add(1);
    repl.tick = tick.0;
    repl.wheel_spins = owner.wheel_spins();

    let mut live: HashSet<u64> = HashSet::with_capacity(last_sent.len());
    for (gid, lin, ang, position, rotation, sleeping, disabled) in q.iter() {
        let key = gid.get();
        live.insert(key);
        let (Some(position), Some(rotation)) = (position, rotation) else {
            error_once!(
                "NetReplicate gid {key} has no complete Avian f64 pose; refusing to serialize a render Transform"
            );
            continue;
        };
        let pos = frame_transform.transform_position(position.0);
        let rot = frame_transform
            .transform_rotation(rotation.0.as_dquat())
            .as_quat();
        // A cosim blow-up emits a NaN/inf `Position` — or velocity, which integrates
        // to inf a frame EARLIER than the pose does. A non-finite value poisons
        // client dead-reckoning (`pos += lv*dt` → ±inf), so drop the whole sample.
        // Check all four and drop the entry so the proxy latches its last good pose.
        // Warn once per gid (cleared on recovery) to avoid per-tick spam.
        // A sleeping or disabled body is at rest: the solver does not integrate the velocity
        // its components retain, so a peer must not extrapolate with it.
        let moving = |velocity: DVec3| {
            if sleeping || disabled {
                DVec3::ZERO
            } else {
                velocity
            }
        };
        let linear = moving(lin.map_or(DVec3::ZERO, |v| v.0.as_dvec3()));
        let angular = moving(ang.map_or(DVec3::ZERO, |v| v.0.as_dvec3()));
        let lv = frame_transform.transform_vector(linear);
        let av = frame_transform.transform_vector(angular);
        if !pos.is_finite() || !rot.is_finite() || !lv.is_finite() || !av.is_finite() {
            if nonfinite_warned.insert(key) {
                warn!(
                    "[sync] non-finite pose/velocity for gid {key}, skipping: pos={pos:?} rot={rot:?} lv={lv:?} av={av:?}"
                );
            }
            continue;
        }
        nonfinite_warned.remove(&key);
        // Fold the reconcile ack into the change key. An owned body that is
        // quantize-stationary (pushing an obstacle, brake+throttle, steering in
        // place) keeps advancing its applied input seq host-side, but the client's
        // `reconcile_owned_prediction` only evaluates a correction on a *new* ack.
        // Keying on `last_input_seq` too ships the ack even when the pose is
        // unchanged, so client prediction can't silently diverge during the stall
        // and then pop on motion resume.
        let last_input_seq = applied.ack(key);
        let entry = snapshot_entry_in_frame(
            key,
            position.0,
            rotation.0.as_dquat(),
            linear,
            angular,
            last_input_seq,
            applied.input_steps(key, tick.0),
            frame_transform,
        );
        // Did this entity change since its last *sent* state? (the existing
        // `only_if_changed` diff). Computed before we move `entry` into the
        // persistent store below.
        let digest = pose_digest(&entry);
        let changed = !config.only_if_changed || last_sent.get(&key) != Some(&digest);
        if changed {
            last_sent.insert(key, digest);
            repl.changed_this_tick.insert(key);
        }
        // Persist the latest entry for EVERY live gid (not just changed ones), so the
        // assembler can seed a body that's static-but-just-entered a peer's interest
        // (the soft-enter baseline). Decoupled from the wire.
        repl.entries.insert(key, entry);
    }
    // Prune diff-cache + warn-set entries for despawned gids (gids are never
    // reused) so neither grows unbounded over a long-lived host with spawn/despawn
    // churn (cosim balloons, transient props, rejoining rovers). `ReplicationState`
    // is pruned the same way so its persistent map tracks the live set.
    last_sent.retain(|k, _| live.contains(k));
    nonfinite_warned.retain(|k| live.contains(k));
    repl.entries.retain(|k, _| live.contains(k));
    // The input-ack watermarks are pruned on the SAME live set (review N1, failure
    // C): they were the one per-gid map this sweep didn't cover, so a host with
    // spawn/despawn churn leaked a slot per dead vessel for the life of the process.
    applied.retain_gids(|k| live.contains(&k));
    // Phase 2: prune the spawn catalog the same way (gids are never reused). A
    // despawned NetSpawn body leaving here means the assembler will re-`Spawn` it for
    // a peer only if a NEW gid is later minted — correct, since the old proxy was
    // already torn down via `broadcast_despawns`.
    repl.spawn_info.retain(|k, _| live.contains(k));
}

/// Max `SnapshotEntry`s per `SnapshotMsg`. L2: cap so each serialized message fits in
/// ONE lightyear fragment ([`SNAPSHOT_FRAGMENT_PAYLOAD_BYTES`]). The f64 frame position
/// and velocities and the f32 rotation make a worst-case entry about 103 B; 11
/// leaves headroom for the enum tag, semantic frame, tick, and Vec length prefix. The
/// `SnapChannel` is `UnorderedUnreliable` with NO fragment retransmit, so a
/// multi-fragment message is lost wholesale if any single fragment drops (delivery
/// ≈ (1 − p_loss)^num_fragments — it gets WORSE as the scene grows). One lost datagram
/// then costs ≤11 entities for one tick (interp hides it), not every body's update.
/// The per-peer assembler (`assemble_and_send_snapshots`) chunks each peer's batch at
/// this bound.
pub const MAX_SNAPSHOT_ENTRIES: usize = 11;
/// Max [`WheelSpinEntry`]s per [`WheelSpinMsg`], for the same single fragment.
pub const MAX_WHEEL_SPIN_ENTRIES: usize = 72;
/// Lightyear's configured single-fragment payload ceiling for this channel.
pub const SNAPSHOT_FRAGMENT_PAYLOAD_BYTES: usize = 1180;

/// Upper bound on the gids a peer with **no view center** is fed (review N5). Big
/// enough that an ordinary scene is unaffected (the fail-open stays a true fail-open
/// for the first ~200 ms of a connect); small enough that a large scene cannot blast
/// full-scene replication at a peer the host knows nothing about.
pub const FAIL_OPEN_CAP: usize = 200;

/// Pure AOI interest computation — the per-peer relevance rule of [`recompute_interest`],
/// extracted so it's unit-testable without a Bevy `App`/`Time`/throttle. For each
/// session in `sessions` (excluding `LOCAL`), returns its interest gid set:
/// owned/possessed force-include ∪ spatial-with-hysteresis ∪ predicted-free-Dynamic.
/// `radius`/`exit_radius`/`predict_radius` are world-unit distances (squared inside).
/// `prev` is the last computed interest (drives hysteresis: a body already in a peer's
/// set is kept until it passes `exit_radius`; otherwise it joins within `radius`).
#[allow(clippy::too_many_arguments)]
pub(crate) fn compute_interest_sets(
    sessions: &[SessionId],
    positions: &HashMap<u64, DVec3>,
    dynamic: &HashSet<u64>,
    table: &[(u64, u64)],
    view_centers: &HashMap<SessionId, DVec3>,
    followers: &crate::user_view::ViewFollowers,
    prev: &HashMap<SessionId, HashSet<u64>>,
    radius: f32,
    exit_radius: f32,
    predict_radius: f32,
) -> HashMap<SessionId, HashSet<u64>> {
    let r_enter2 = f64::from(radius).powi(2);
    let r_exit2 = f64::from(exit_radius).powi(2);
    let r_pred2 = f64::from(predict_radius).powi(2);
    let all: HashSet<u64> = positions.keys().copied().collect();

    let mut next: HashMap<SessionId, HashSet<u64>> = HashMap::with_capacity(sessions.len());
    for &session in sessions {
        if session == SessionId::LOCAL {
            continue; // the host itself isn't a remote peer
        }
        let owned: Vec<u64> = table
            .iter()
            .filter_map(|&(g, s)| (s == session.0).then_some(g))
            .collect();
        // Center: what a user who follows another one sees, else the possessed
        // vehicle, else what a free observer sees, else fail open to everything.
        let seen = view_centers.get(&session).copied();
        let center = seen
            .filter(|_| followers.follows(session))
            .or_else(|| owned.iter().find_map(|g| positions.get(g).copied()))
            .or(seen);
        let Some(c) = center else {
            // FAIL-OPEN, BUT BOUNDED (review N5). A peer with no view center gets
            // "everything" — and that is the state for the first ~200 ms of EVERY
            // connect, and PERMANENTLY for a free observer whose `UserView` reports
            // are dropped (they ride the lossy `ControlStream`). Unbounded, that
            // silently reinstates full-scene replication for the peer that can least
            // afford it. Cap the fail-open set: keep at most `FAIL_OPEN_CAP` gids,
            // chosen by gid order so the choice is deterministic across peers and
            // recomputes (there is no center to be "nearest" to — that is the whole
            // problem — so distance cannot rank them). The peer's real set lands on
            // its next recompute, the moment a center exists.
            let mut set: HashSet<u64> = if all.len() <= FAIL_OPEN_CAP {
                all.clone()
            } else {
                let mut gids: Vec<u64> = all.iter().copied().collect();
                gids.sort_unstable();
                gids.into_iter().take(FAIL_OPEN_CAP).collect()
            };
            // The peer's own vessels are never culled, cap or no cap.
            set.extend(owned.iter().copied());
            next.insert(session, set);
            continue;
        };
        let prev_set = prev.get(&session);
        let mut set: HashSet<u64> = owned.iter().copied().collect(); // (1) force-include owned
        for (&g, &p) in positions {
            let d2 = p.distance_squared(c);
            // (2) spatial with hysteresis: enter at `radius`, keep until past `exit_radius`.
            let was_in = prev_set.is_some_and(|s| s.contains(&g));
            let threshold = if was_in { r_exit2 } else { r_enter2 };
            // (3) predicted free Dynamic: force-keep within the (wider) predict radius.
            let predict_keep = dynamic.contains(&g) && d2 <= r_pred2;
            if d2 <= threshold || predict_keep {
                set.insert(g);
            }
        }
        next.insert(session, set);
    }
    next
}

/// Pure per-peer snapshot diff — the send decision of `assemble_and_send_snapshots`,
/// extracted for testability (no `ServerMultiMessageSender`). Given a peer's interest
/// `set`, the latest `entries`, and that peer's `digest` of last-sent
/// [`PoseDigest`] per gid, returns the batch to send and
/// updates `digest` in place. A body is sent if the peer lacks it (soft-enter
/// baseline), holds a stale pose/ack, or was last sent its unchanged pose a refresh
/// period before `now_secs`; out-of-interest gids are evicted so a later re-entry
/// re-baselines (soft exit). Of the velocity the key holds only whether the body
/// is at rest (see [`pose_digest`]).
pub fn diff_peer_batch(
    set: &HashSet<u64>,
    entries: &HashMap<u64, SnapshotEntry>,
    digest: &mut HashMap<u64, SentPose>,
    now_secs: f64,
    refresh_secs: f64,
) -> Vec<SnapshotEntry> {
    let mut batch: Vec<SnapshotEntry> = Vec::new();
    for &gid in set {
        let Some(entry) = entries.get(&gid) else {
            continue;
        };
        let key = pose_digest(entry);
        let current = digest.get(&gid).is_some_and(|&(sent, sent_at)| {
            sent == key && now_secs - sent_at < snapshot_refresh_period(gid, refresh_secs)
        });
        if !current {
            batch.push(entry.clone());
            digest.insert(gid, (key, now_secs));
        }
    }
    digest.retain(|gid, _| set.contains(gid));
    batch
}

/// One wheel's last rate sent to one peer, as its bits, and the host's real
/// time, in seconds, when it left.
pub type SentSpin = (u32, f64);

/// The wheel rates to send one peer: of each wheel whose carrier is in the
/// peer's interest `set`, a rate that differs from the one last sent or that
/// was sent a refresh period ago. The counterpart of [`diff_peer_batch`].
pub fn diff_peer_wheel_spins(
    set: &HashSet<u64>,
    spins: &HashMap<u64, HostWheelSpin>,
    digest: &mut HashMap<u64, SentSpin>,
    now_secs: f64,
    refresh_secs: f64,
) -> Vec<WheelSpinEntry> {
    digest.retain(|gid, _| {
        spins
            .get(gid)
            .is_some_and(|spin| set.contains(&spin.carrier))
    });
    let mut batch = Vec::new();
    for (&gid, spin) in spins {
        if !set.contains(&spin.carrier) {
            continue;
        }
        let bits = spin.rate.to_bits();
        let current = digest.get(&gid).is_some_and(|&(sent, sent_at)| {
            sent == bits && now_secs - sent_at < snapshot_refresh_period(gid, refresh_secs)
        });
        if !current {
            batch.push(WheelSpinEntry {
                gid,
                rate: spin.rate,
            });
            digest.insert(gid, (bits, now_secs));
        }
    }
    batch
}

/// Shortest refresh period the host accepts, in seconds.
pub const MIN_SNAPSHOT_REFRESH_SECS: f64 = 0.25;

/// A body's refresh period: `refresh_secs` lengthened by up to half, by gid.
fn snapshot_refresh_period(gid: u64, refresh_secs: f64) -> f64 {
    refresh_secs.max(MIN_SNAPSHOT_REFRESH_SECS) * (1.0 + (gid % 16) as f64 / 32.0)
}

/// Host: recompute each connected peer's area-of-interest set (B4 **Phase 1** — this
/// now drives the wire: `assemble_and_send_snapshots` routes pose updates by it).
///
/// A peer's interest is the union of:
///   1. **Owned/possessed** gids (the authoritative `SessionRegistry` table) —
///      force-included regardless of distance, so an owner never loses its own
///      far-flung vehicle.
///   2. **Spatial** bodies within the AOI radius of the peer's view center, with
///      hysteresis: a body OUTSIDE the set joins within `view_range_m` (enter), a body
///      ALREADY in the set stays until it recedes past `aoi_exit_ratio` times that (exit). The
///      enter<exit band stops boundary-hovering bodies from flapping (each flap is a
///      re-baseline). Previous set comes from the last `interest.0` value.
///   3. **Predicted free Dynamic** bodies within the exit radius — ownerless
///      `RigidBody::Dynamic` the client locally predicts; their authoritative stream
///      can't be culled by raw distance or the prediction silently desyncs.
///
/// View center = what the peer reports to see ([`crate::user_view::UserViewMsg`]) if it
/// follows another user or possesses no vehicle, else its possessed vehicle, else **fail open**
/// (interested in everything) so the cull can never blind a client.
pub fn recompute_interest(
    role: Res<NetworkRole>,
    (config, timing): (Res<NetworkConfig>, Res<NetworkTimingSettings>),
    // Real time: a peer that joins a paused host still gets its interest set.
    time: Res<Time<Real>>,
    mut acc: Local<f32>,
    mut diag_acc: Local<f32>,
    registry: Res<SessionRegistry>,
    rbac: Res<lunco_core_session::SessionRbac>,
    view_centers: Res<ViewCenters>,
    frames: crate::user_view::WireFrames,
    followers: Res<crate::user_view::ViewFollowers>,
    q: Query<(Entity, &GlobalEntityId, Option<&RigidBody>), With<NetReplicate>>,
    q_parents: Query<&ChildOf>,
    q_grids: Query<&Grid>,
    q_spatial: Query<(Option<&CellCoord>, &Transform)>,
    mut interest: ResMut<PeerInterest>,
) {
    if !role.is_host() {
        return;
    }
    *acc += time.delta_secs();
    let interval = 1.0 / config.interest_hz.max(1.0);
    if *acc < interval {
        return;
    }
    *acc = 0.0;

    // One f64 root-frame composition per replicated body. The hierarchy owns
    // all translated/rotated nested grids; AOI never assumes a global cell edge
    // or treats an immediate-grid cell as world coordinates.
    let mut positions: HashMap<u64, DVec3> = HashMap::new();
    let mut dynamic: HashSet<u64> = HashSet::new();
    let table = registry.snapshot(); // hoist the ownership table once
    let owned_any: HashSet<u64> = table.iter().map(|&(g, _)| g).collect();
    for (entity, gid, rb) in q.iter() {
        let key = gid.get();
        let abs =
            match lunco_spatial::coords::world_position(entity, &q_parents, &q_grids, &q_spatial) {
                Ok(abs) => abs,
                Err(error) => {
                    error_once!("cannot compute AOI position for gid {key}: {error}");
                    continue;
                }
            };
        positions.insert(key, abs.0);
        // Predict candidate = Dynamic AND ownerless (owned Dynamic bodies are already
        // force-included for their owner; here we mean the free rocks/balloons every
        // nearby client predicts).
        if matches!(rb, Some(RigidBody::Dynamic)) && !owned_any.contains(&key) {
            dynamic.insert(key);
        }
    }
    let mut centers: HashMap<SessionId, DVec3> = HashMap::new();
    for (&session, view) in &view_centers.0 {
        match frames.root_position(view) {
            Some(position) => {
                centers.insert(session, position);
            }
            None => error_once!(
                "cannot place the view of {session:?}: {:?} is missing or disconnected",
                view.frame
            ),
        }
    }
    let total = positions.len();
    let sessions: Vec<SessionId> = rbac.sessions.keys().map(|&r| SessionId(r)).collect();
    let range = timing.view_range_m as f32;
    interest.0 = compute_interest_sets(
        &sessions,
        &positions,
        &dynamic,
        &table,
        &centers,
        &followers,
        &interest.0,
        range,
        range * config.aoi_exit_ratio,
        range * config.aoi_exit_ratio,
    );

    // Throttled diagnostic (~5 s): how much of the broadcast AOI culls in practice.
    *diag_acc += interval;
    if *diag_acc >= 5.0 && !interest.0.is_empty() {
        *diag_acc = 0.0;
        let bodies = total;
        let total = total.max(1);
        let peers = interest.0.len();
        let avg = interest.0.values().map(|s| s.len()).sum::<usize>() as f32 / peers as f32;
        info!(
            "[net][aoi] {peers} peer(s), {bodies} replicated bodies; avg interest {avg:.0}/{total} \
             (~{:.0}% of bodies replicated per peer)",
            100.0 * avg / total as f32,
        );
    }
}

/// Host: when a runtime-spawned networked root gets its id minted, record its spawn
/// catalog (`entry_id` + pose) in [`ReplicationState::spawn_info`] (B4 Phase 2).
///
/// This **no longer broadcasts** the `Spawn` to `All` — the per-peer assembler
/// (`assemble_and_send_snapshots`) sends each peer a `Spawn` the instant the body
/// enters its interest, so a cosim balloon / obstacle-field prop spawned far from a
/// player never reaches that player. `spawn_info` is the catalog the assembler reads;
/// it's pruned to the live set by `gather_snapshot`.
pub fn track_spawn_info(
    owner: HostReplicationFacts,
    q: Query<(&GlobalEntityId, &NetSpawn), Added<GlobalEntityId>>,
    mut repl: ResMut<ReplicationState>,
) {
    if !owner.role.is_host() {
        return;
    }
    let Some(lunco_core_session::ReplicationScope::Twin(owner)) = owner.scope.host_scene_scope()
    else {
        return;
    };
    for (gid, spawn) in q.iter() {
        repl.spawn_info.insert(
            gid.get(),
            SpawnReplicationMsg {
                scope: crate::scope::wire_scope(lunco_core_session::ReplicationScope::Twin(owner)),
                gid: gid.get(),
                entry_id: spawn.entry_id.clone(),
                position: spawn.position.to_array(),
                rotation: spawn.rotation.to_array(),
            },
        );
    }
}

/// Host: when a replicated entity is removed (Inspector delete, cosim teardown,
/// despawn), replicate the removal so clients despawn their local proxy instead
/// of leaving a frozen kinematic ghost pinned at its last replicated pose.
///
/// The inverse of [`track_spawn_info`]'s catalog. A removed entity can no longer be
/// queried for its `GlobalEntityId`, so the gid is read from a per-entity cache
/// refreshed each run from the live `NetReplicate` set — the entity is still in
/// the cache (populated the prior frame) when its removal surfaces here. Rides
/// the reliable `CommandBus` to **all** peers (a despawn must reach anyone holding
/// the proxy, in- or out-of-interest), so a dropped despawn can't resurrect the ghost.
pub fn broadcast_despawns(
    owner: HostReplicationFacts,
    mut removed: RemovedComponents<GlobalEntityId>,
    mut known: Local<HashMap<Entity, (lunco_core_session::ReplicationScope, u64)>>,
    q_added: Query<(Entity, &GlobalEntityId), Added<GlobalEntityId>>,
    mut outbox: ResMut<SyncOutbox>,
) {
    if !owner.role.is_host() {
        return;
    }
    // Maintain the Entity→gid cache INCREMENTALLY (insert on spawn) rather than
    // clearing + rebuilding it from a full query every frame: a removed entity can
    // no longer be queried for its gid, so it must be cached from when it was alive.
    // Driven by `Added<GlobalEntityId>` — the same trigger `track_spawn_info`
    // uses — so a Spawn and its later Despawn are emitted symmetrically. Kept
    // self-contained (vs reusing GlobalEntityIndex) to avoid coupling to that
    // registry's removal-cleanup ordering.
    for (entity, gid) in q_added.iter() {
        if let Some(scope) = owner.scope.host_scene_scope() {
            known.insert(entity, (scope, gid.get()));
        }
    }
    for entity in removed.read() {
        if let Some((scope, gid)) = known.remove(&entity) {
            outbox.0.push((
                SyncChannel::CommandBus,
                SyncEnvelope::Despawn(DespawnReplicationMsg {
                    scope: crate::scope::wire_scope(scope),
                    gid,
                }),
            ));
        }
    }
}

/// Generate a stable, pleasant color for a user session based on the Catppuccin palette.
pub fn generate_user_color(session_id: u64) -> [u8; 3] {
    let colors = [
        [203, 166, 247], // mauve
        [243, 139, 168], // red
        [250, 179, 135], // peach
        [249, 226, 175], // yellow
        [166, 227, 161], // green
        [148, 226, 213], // teal
        [137, 220, 235], // sky
        [116, 199, 236], // sapphire
        [137, 180, 250], // blue
        [180, 190, 254], // lavender
    ];
    let idx = (session_id as usize) % colors.len();
    colors[idx]
}

// ── Plugin (always-on; inert in single-player) ────────────────────────────────

/// Registers the wire substrate. Added unconditionally by `LunCoApiPlugin`; all
/// its systems early-return under [`NetworkRole::Standalone`], so single-player
/// pays nothing.
pub struct SyncPlugin;

/// Startup system to register the host session in SessionRbac (Owner role, authenticated).
fn setup_host_rbac(local: Res<LocalSession>, mut rbac: ResMut<lunco_core_session::SessionRbac>) {
    rbac.sessions.insert(
        local.0.0,
        lunco_core_session::UserSession {
            session_id: local.0,
            username: "Host".to_string(),
            role: lunco_core_session::AuthorityRole::Owner,
            authenticated: true,
            // The host issues its own credential — `is_authorized` now requires a
            // server-issued token (review M2), and the host trivially holds one.
            token: Some(lunco_id::random_token()),
        },
    );
}

/// Observer system to handle Profile updates: marks client as authenticated and promotes role.
fn on_update_profile_rbac(
    trigger: On<lunco_core_session::commands::UpdateProfile>,
    guard: Res<lunco_core_session::SyncApplyGuard>,
    local: Res<LocalSession>,
    mut rbac: ResMut<lunco_core_session::SessionRbac>,
) {
    let origin = guard.0.unwrap_or(local.0);
    let username = trigger.event().name.clone();

    // Promote only a session the SERVER already issued (it carries a server token
    // from `on_server_connected`/`setup_host_rbac`). A name alone no longer mints an
    // authenticated session — that was the token-less self-promotion of review M2.
    // An origin not in the map (or tokenless) is a profile update from a source the
    // server never authenticated; ignore it rather than fabricate authority.
    let Some(session) = rbac.sessions.get_mut(&origin.0) else {
        debug!(
            "[net] RBAC: UpdateProfile from non-issued session {} ignored",
            origin.0
        );
        return;
    };
    if session.token.is_none() {
        warn!(
            "[net] RBAC: session {} has no server token; refusing promotion",
            origin.0
        );
        return;
    }
    session.username = username;
    info!(
        "[net] RBAC: session {} set name '{}' (server-assigned role {:?})",
        origin.0, session.username, session.role
    );
}

// NOTE: the obstacle-field spec no longer rides a bespoke host→client command
// broadcast. It is journaled as a `DomainKind::ObstacleField` op at its command
// chokepoint (`lunco_obstacle_field::journal`) and rides the domain-generic
// journal plane like every other domain — so a tweak now syncs BOTH directions
// (any peer can tune), persists across a restart, and joins the canonical twin
// history. The sandbox `replay_scenario_journal_obstacle` leg installs a peer's
// spec + regenerates. (Was `sync_obstacle_field_spec`; removed per the
// "each datum one plane / kill bespoke broadcast" taxonomy.)

impl Plugin for SyncPlugin {
    fn build(&self, app: &mut App) {
        if !app.is_plugin_added::<EmbodimentCorePlugin>() {
            app.add_plugins(EmbodimentCorePlugin);
        }
        lunco_settings::ensure_download_settings(app);
        // CONVENTION: SyncPlugin initializes ONLY wire-only state (envelope
        // queues, dedup, transport/replication config). Always-on substrate
        // resources — anything read by systems that run even with networking
        // off (e.g. AppliedInputSeq / OwnedInputLog) — belong in
        // LunCoCoreSessionPlugin (lunco-core-session), never here. SyncPlugin is
        // behind the `networking` feature, so initializing substrate here panics
        // single-player builds.
        crate::user_view::build(app);
        app.init_resource::<lunco_core::ActiveCommandId>();
        app.add_observer(capture_port_control);
        app.init_resource::<SyncOutbox>()
            .init_resource::<SyncDirectOutbox>()
            .init_resource::<SnapshotGather>()
            .init_resource::<SyncInbox>()
            .init_resource::<SyncDedup>()
            .init_resource::<UnackedControl>()
            .init_resource::<lunco_time::TransportAuthority>()
            // Wire-fed snapshot inbox (review C7: moved out of core's always-on
            // set — pushed by `drain_sync_inbox` here, drained by the prediction
            // ingest; nothing outside this crate touches it).
            .init_resource::<lunco_networking_core::session::IncomingSnapshots>()
            .init_resource::<NetworkConfig>()
            // B4 interest management: persistent per-gid state (written by
            // `gather_snapshot`) + per-peer interest sets (written by
            // `recompute_interest`, consumed by the server-side per-peer assembler)
            .init_resource::<ReplicationState>()
            .init_resource::<crate::scenario_sync::DeferredSceneMessages>()
            .init_resource::<crate::journal_plane::ReplicatedJournal>()
            .init_resource::<crate::scenario_sync::HandshakenConnection>()
            .init_resource::<crate::scope::ApplicationJournalBinding>()
            .init_resource::<PeerInterest>()
            // Scenario distribution: the client-side stash of the host's
            // manifest (filled by the `ScenarioManifest` arm of
            // `drain_sync_inbox`). The host-side publisher resource
            // (`ScenarioManifestResource`) is initialized in `setup_host` —
            // it's host-only and must not exist in single-player/client builds.
            .init_resource::<crate::scenario_sync::RemoteScenarioManifest>()
            // Phase-3 asset transfer: the client-side download bookkeeping +
            // inbound chunk queue, and the host-side request queue. All three are
            // touched by the shared `drain_sync_inbox` (via `InboundClientCtx`) /
            // client systems, so they must exist on every peer regardless of role.
            // Host-only serve state (`HostAssetPaths`/`AssetServeTasks`) is
            // initialized in `setup_host`.
            .init_resource::<crate::scenario_sync::AssetDownloads>()
            .init_resource::<crate::scenario_sync::IncomingAssetChunks>()
            .init_resource::<crate::scenario_sync::PendingAssetRequests>()
            // Inbound asset offers, pushed by the shared `drain_sync_inbox`
            // (`InboundClientCtx`) on every peer — so it must exist regardless of
            // role, not only after `setup_host`.
            .init_resource::<crate::scenario_sync::PendingAssetOffers>()
            .init_resource::<crate::scenario_sync::AssetPersist>()
            .init_resource::<crate::scenario_sync::AssetCacheProbe>()
            .init_resource::<crate::scenario_sync::CacheProbeState>()
            .init_resource::<crate::http_fetch::AssetHttpFetch>()
            .init_resource::<crate::scenario_sync::ScenarioDownloadStatus>()
            .init_resource::<crate::scenario_sync::CachedTwinsRegistry>()
            .init_resource::<crate::scenario_sync::ScenarioCacheLimits>()
            .init_resource::<crate::scenario_sync::CachedTwinsIndex>()
            // Inbound host `RunStatus` presence updates, pushed by the shared
            // `drain_sync_inbox` (`InboundClientCtx`) — the CLIENT arm is the
            // writer, so it must exist on every peer. It was host-init-only
            // (`setup_host` + the GUI sandbox), which panicked any lean client
            // (`net_smoke --connect`) on its first drained message: the same
            // missing-resource class as `PendingAssetOffers` above.
            .init_resource::<PendingRunStatus>()
            .init_resource::<crate::journal_plane::JournalIngressOrigins>()
            .register_settings_section::<NetworkTimingSettings>()
            .init_resource::<SyncChannelRegistry>()
            .add_observer(apply_sync_command)
            .add_observer(report_refused_command)
            .add_observer(answer_refused_request)
            .add_observer(answer_sign_in)
            .add_observer(on_update_profile_rbac)
            .add_observer(crate::scenario_sync::on_twin_closed_client)
            .add_observer(crate::journal_plane::on_replication_owner_retired)
            .add_systems(
                PreUpdate,
                crate::scenario_sync::reconcile_client_scenario_owner,
            )
            .add_systems(
                Startup,
                (setup_host_rbac, crate::scope::bind_application_journal),
            )
            // Journal plane: stamp this peer's stable per-install journal author
            // (both roles) so edits are attributable + durable across reconnects.
            // Reactive: runs once the frame the JournalResource appears.
            .add_systems(
                Update,
                (
                    crate::scope::bind_application_journal,
                    crate::journal_plane::stamp_local_journal_author,
                )
                    .chain()
                    .run_if(resource_added::<lunco_doc_bevy::JournalResource>),
            )
            .add_systems(
                PreUpdate,
                bind_transport_authority.run_if(resource_exists_and_changed::<NetworkRole>),
            )
            .add_systems(
                Update,
                (
                    drain_sync_inbox,
                    track_spawn_info,
                    broadcast_despawns,
                    // B4 Phase 1: compute per-peer AOI interest sets (host-only, throttled
                    // to `interest_hz`). The server-side `assemble_and_send_snapshots`
                    // routes pose updates by these sets.
                    recompute_interest,
                    resend_unacked_control.after(drain_sync_inbox),
                    // Journal plane: both roles stream new journal entries — the
                    // host relays all (fan-out hub), clients send their own edits.
                    // Policies ride this too — a `LunCoPolicy` prim is a USD doc op —
                    // so there is no separate policy broadcast.
                    crate::journal_plane::broadcast_journal_entries,
                )
                    // Standalone has no wire to produce for or consume from.
                    .run_if(crate::wire_is_live),
            )
            // Scenario asset transfer (Phase 3 + G1/G2/G3), client-side. Split
            // into its own tuple (bevy caps system-tuple arity); ordered after
            // `drain_sync_inbox` so the manifest/chunk queues it fills are current
            // this frame, and `drive_cache_probe` runs before
            // `request_missing_assets` so already-cached CIDs are skipped.
            .add_systems(
                Update,
                (
                    (
                        crate::scenario_sync::drive_cache_probe,
                        // Bytes plane: HTTP when the host advertises an endpoint,
                        // else the in-session chunk request below. Exactly one of the
                        // two claims each CID (both gate on `requested`).
                        crate::http_fetch::fetch_missing_assets_http,
                        crate::scenario_sync::request_missing_assets,
                        crate::scenario_sync::reassemble_asset_chunks,
                        crate::scenario_sync::drain_persist_results,
                        // Persist immutable admission metadata once fully cached.
                        crate::scenario_sync::write_scenario_index,
                        // G2: refresh the download-progress resource for the overlay.
                        crate::scenario_sync::update_scenario_download_status,
                    )
                        // The download ferry only moves bytes a HOST advertised —
                        // standalone skips it (C12). Mid-download LeaveServer just
                        // stops the bookkeeping; the async persist writes finish
                        // on their own.
                        .run_if(crate::wire_is_live),
                    // Rebuild the cached-twins registry from retained revision records.
                    // UNGATED on purpose: the cached-twins menu lists previously
                    // downloaded twins in single-player too, and the system is a
                    // one-shot (internal `kicked` latch) + channel poll.
                    crate::scenario_sync::refresh_cached_twins_registry,
                )
                    .after(drain_sync_inbox),
            )
            // `gather_snapshot` runs on the sim clock (`FixedPostUpdate`): it only
            // writes our `SyncOutbox` (never calls lightyear), so it's safe off the
            // render clock. This decouples snapshot GENERATION (a steady 20 Hz,
            // tick-stamped, even when the window is unfocused and `Update` is
            // render-throttled to ~5 Hz) from snapshot SEND (the ferry, still
            // `Update`). The ferry then drains several queued snapshots in one
            // throttled frame — a burst — but each carries its host `SimTick`, so
            // the client interpolates them in tick-space and motion stays smooth
            // (see `interpolate_proxies`).
            // `.after(Writeback)`: sample the pose AFTER avian has integrated this
            // tick and synced `Position`/`Rotation` → `Transform`, so the snapshot's
            // pose and its `last_input_seq` ack are a consistent post-step pair  —
            // matching how the client records its predicted pose (`record_predicted_state`,
            // also after writeback). Otherwise the host could ship last-tick's pose
            // stamped with this-tick's ack (a 1-tick mispair the client reconciles away).
            // Schedule = `FixedPostUpdate`, NOT `FixedUpdate`: avian's
            // `PhysicsSystems::Writeback` set runs in `FixedPostUpdate`, so an
            // `.after(Writeback)` in `FixedUpdate` constrains nothing (zero set
            // members there → silent no-op) and would sample last-tick's pose
            // stamped with this-tick's `last_input_seq`. `FixedPostUpdate` is on
            // the same fixed clock (keeps the steady-20 Hz decoupling) AND honors
            // the ordering — matching the client's `record_predicted_state`,
            // which also records after writeback in `FixedPostUpdate`.
            .add_systems(
                FixedPostUpdate,
                (|| GatherPass::Step)
                    .pipe(gather_snapshot)
                    .after(PhysicsSystems::Writeback),
            )
            // A stopped simulation takes no further step, so the steps since the
            // last gather would never be sent: peers would hold a pose up to one
            // replication interval old for as long as the pause lasts.
            .add_systems(
                Update,
                (|| GatherPass::Stopped)
                    .pipe(gather_snapshot)
                    .run_if(stopped_with_ungathered_steps),
            );
        // Scenario-distribution commands (PromoteScenario) — its own
        // `register_commands!` set in the `scenario_sync` module.
        crate::scenario_sync::register_all_commands(app);
        // Policies are authored as `LunCoPolicy` USD prims (ordinary `ApplyUsdOp`
        // doc ops) and activated by the projector in the assembly crate — no
        // imperative policy command to register here.
    }
}

#[cfg(test)]
mod codec_roundtrip {
    use super::*;
    use crate::codec::{deserialize_env, serialize_env};
    use crate::journal_plane::JournalEntryMsg;

    #[test]
    fn snapshot_envelope_roundtrips_through_bincode() {
        let position_m = [384_400_000.125, -12_345.5, 3.0];
        let rotation = Quat::from_rotation_y(0.7).to_array();
        let env = SyncEnvelope::Snapshot(SnapshotMsg {
            scope: crate::scope::WireSceneScope::Application,
            tick: 42,
            frame: ReferenceFrame::BodyFixed {
                body: lunco_celestial::ephemeris_id::MOON,
            },
            entries: vec![SnapshotEntry {
                gid: 7,
                position_m,
                rotation,
                lv: [0.1, 0.0, -0.2],
                av: [0.0, 0.5, 0.0],
                last_input_seq: 99,
                input_steps: 4,
            }],
        });
        let bytes = serialize_env(&env).expect("serialize");
        let back = deserialize_env(&bytes).expect("deserialize");
        match back {
            SyncEnvelope::Snapshot(s) => {
                assert_eq!(s.tick, 42);
                assert_eq!(s.entries.len(), 1);
                assert_eq!(s.entries[0].gid, 7);
                assert_eq!(s.entries[0].last_input_seq, 99);
                assert_eq!(s.entries[0].position_m, position_m);
                assert_eq!(s.entries[0].rotation, rotation);
            }
            _ => panic!("wrong variant after round-trip"),
        }
    }

    /// Physics truth crosses as f64 in a named semantic frame. Orbital magnitudes
    /// therefore cannot saturate or depend on a sender's private Grid edge.
    #[test]
    fn f64_snapshot_position_is_exact_at_orbital_range() {
        let world = DVec3::new(3.667e8, -1.2e7, 2.5e5) + DVec3::new(123.456, -0.789, 987.654);
        let env = SyncEnvelope::Snapshot(SnapshotMsg {
            scope: crate::scope::WireSceneScope::Application,
            tick: 1,
            frame: ReferenceFrame::BodyFixed {
                body: lunco_celestial::ephemeris_id::MOON,
            },
            entries: vec![SnapshotEntry {
                gid: 1,
                position_m: world.to_array(),
                rotation: Quat::IDENTITY.to_array(),
                lv: [0.0; 3],
                av: [0.0; 3],
                last_input_seq: 0,
                input_steps: 4,
            }],
        });
        let back = deserialize_env(&serialize_env(&env).unwrap()).unwrap();
        let SyncEnvelope::Snapshot(snapshot) = back else {
            panic!("wrong variant after round-trip");
        };
        assert_eq!(snapshot.entries[0].position_m, world.to_array());
    }

    #[test]
    fn snapshot_crosses_private_grids_through_one_semantic_frame() {
        use lunco_spatial::coords::GridFrameTransform;

        let host_to_semantic = GridFrameTransform {
            translation: DVec3::new(384_400_000.0, -12_000.0, 800.0),
            rotation: DQuat::from_euler(EulerRot::YXZ, 0.4, -0.2, 0.1),
        };
        let semantic_to_client = GridFrameTransform {
            translation: DVec3::new(-250.0, 75.0, 12.0),
            rotation: DQuat::from_euler(EulerRot::ZYX, -0.3, 0.15, 0.05),
        };
        let host_position = DVec3::new(12.5, -4.0, 88.25);
        let host_rotation = DQuat::from_rotation_y(0.7);
        let host_lv = DVec3::new(2.0, -0.25, 0.5);
        let host_av = DVec3::new(0.01, 0.03, -0.02);

        let entry = snapshot_entry_in_frame(
            17,
            host_position,
            host_rotation,
            host_lv,
            host_av,
            91,
            7,
            host_to_semantic,
        );
        let sample = snapshot_sample_in_active_frame(entry, 123, semantic_to_client);

        let expected_position = semantic_to_client
            .transform_position(host_to_semantic.transform_position(host_position));
        let expected_rotation = semantic_to_client
            .transform_rotation(host_to_semantic.transform_rotation(host_rotation));
        let expected_lv =
            semantic_to_client.transform_vector(host_to_semantic.transform_vector(host_lv));
        let expected_av =
            semantic_to_client.transform_vector(host_to_semantic.transform_vector(host_av));

        assert!((DVec3::from_array(sample.pos) - expected_position).length() < 1.0e-8);
        // The vector part of the relative rotation is half the angle between
        // the two; `angle_between` cannot resolve an angle this small.
        let relative = expected_rotation.inverse() * Quat::from_array(sample.r).as_dquat();
        assert!(
            2.0 * relative.xyz().length() < 1.0e-6,
            "the rotation crosses at f32 precision: {relative:?}"
        );
        assert!((DVec3::from_array(sample.lv) - expected_lv).length() < 1.0e-12);
        assert!((DVec3::from_array(sample.av) - expected_av).length() < 1.0e-12);
        assert_eq!(sample.last_input_seq, 91);
        assert_eq!(sample.input_steps, 7);
        assert_eq!(sample.tick, 123);
    }

    #[test]
    fn max_snapshot_batch_fits_one_transport_fragment() {
        let entry = SnapshotEntry {
            gid: u64::MAX,
            position_m: [f64::MAX; 3],
            rotation: [f32::MAX; 4],
            lv: [f64::MAX; 3],
            av: [f64::MAX; 3],
            last_input_seq: u32::MAX,
            input_steps: 4,
        };
        let bytes = serialize_env(&SyncEnvelope::Snapshot(SnapshotMsg {
            scope: crate::scope::WireSceneScope::Application,
            tick: u64::MAX,
            frame: ReferenceFrame::BodyFixed {
                body: lunco_celestial::ephemeris_id::MOON,
            },
            entries: vec![entry; MAX_SNAPSHOT_ENTRIES],
        }))
        .unwrap();
        assert!(
            bytes.len() <= SNAPSHOT_FRAGMENT_PAYLOAD_BYTES,
            "{} entries serialize to {} B, exceeding the {} B transport fragment",
            MAX_SNAPSHOT_ENTRIES,
            bytes.len(),
            SNAPSHOT_FRAGMENT_PAYLOAD_BYTES
        );
    }

    #[test]
    fn a_full_wheel_spin_batch_fits_one_transport_fragment_and_roundtrips() {
        let message = WheelSpinMsg {
            scope: crate::scope::WireSceneScope::Application,
            tick: u64::MAX,
            wheels: vec![
                WheelSpinEntry {
                    gid: u64::MAX,
                    rate: -4.5,
                };
                MAX_WHEEL_SPIN_ENTRIES
            ],
        };
        let bytes = serialize_env(&SyncEnvelope::WheelSpins(message.clone())).unwrap();
        assert!(
            bytes.len() <= SNAPSHOT_FRAGMENT_PAYLOAD_BYTES,
            "{} B",
            bytes.len()
        );
        match deserialize_env(&bytes) {
            Some(SyncEnvelope::WheelSpins(decoded)) => assert_eq!(decoded, message),
            other => panic!("unexpected envelope {other:?}"),
        }
    }

    #[test]
    fn broken_joints_roundtrip() {
        let message = BrokenJointsMsg {
            scope: crate::scope::WireSceneScope::Twin { mount_id: 3 },
            joints: vec![2, 9],
        };
        let bytes = serialize_env(&SyncEnvelope::BrokenJoints(message.clone())).unwrap();
        match deserialize_env(&bytes) {
            Some(SyncEnvelope::BrokenJoints(decoded)) => assert_eq!(decoded, message),
            other => panic!("unexpected envelope {other:?}"),
        }
    }

    #[test]
    fn program_models_roundtrip() {
        let message = ProgramModelsMsg {
            scope: crate::scope::WireSceneScope::Twin { mount_id: 3 },
            programs: vec![(7, "Simple".to_owned(), true)],
        };
        let bytes = serialize_env(&SyncEnvelope::ProgramModels(message.clone())).unwrap();
        match deserialize_env(&bytes) {
            Some(SyncEnvelope::ProgramModels(decoded)) => assert_eq!(decoded, message),
            other => panic!("unexpected envelope {other:?}"),
        }
    }

    #[test]
    fn session_values_roundtrip() {
        use lunco_telemetry_core::TelemetryValue;
        let message = SessionValuesMsg {
            scope: crate::scope::WireSceneScope::Twin { mount_id: 3 },
            values: [(
                "navigation.orders".to_owned(),
                TelemetryValue::Array(vec![TelemetryValue::F64(1.5), TelemetryValue::I64(9)]),
            )]
            .into(),
            whole: true,
        };
        let bytes = serialize_env(&SyncEnvelope::SessionValues(message.clone())).unwrap();
        match deserialize_env(&bytes) {
            Some(SyncEnvelope::SessionValues(decoded)) => assert_eq!(decoded, message),
            other => panic!("unexpected envelope {other:?}"),
        }
    }

    /// Settles in its handler, or in the commands its handler queues.
    #[derive(Event, bevy::reflect::Reflect, Clone, Default)]
    #[reflect(Event, Default)]
    struct SettlingProbe {
        queued: bool,
        fails: bool,
    }

    #[test]
    fn network_commands_leave_no_outcome_in_the_result_store() {
        use lunco_core::{ActiveCommandId, CommandOutcome, CommandResults};
        let mut world = World::new();
        world.insert_resource(NetworkRole::Client);
        world.init_resource::<AppTypeRegistry>();
        world
            .resource::<AppTypeRegistry>()
            .write()
            .register::<SettlingProbe>();
        world.init_resource::<GlobalEntityIndex>();
        world.init_resource::<ActiveCommandId>();
        world.init_resource::<CommandResults>();
        world.init_resource::<SyncApplyGuard>();
        world.add_observer(
            |probe: On<SettlingProbe>,
             active: Res<ActiveCommandId>,
             mut results: ResMut<CommandResults>,
             mut commands: Commands| {
                let id = active.get().unwrap();
                let outcome = if probe.fails {
                    CommandOutcome::Failed("no".to_owned())
                } else {
                    CommandOutcome::Succeeded(lunco_command_contracts::Ack::new(OpId(id)))
                };
                if probe.queued {
                    results.insert(id, CommandOutcome::Pending);
                    commands.queue(move |world: &mut World| {
                        world.resource_mut::<CommandResults>().insert(id, outcome);
                    });
                } else {
                    results.insert(id, outcome);
                }
            },
        );
        // An outcome a local caller has not read yet. The store keeps 1024.
        let unread = u64::MAX;
        world
            .resource_mut::<CommandResults>()
            .insert(unread, CommandOutcome::Failed("unread".to_owned()));
        for n in 0..1200_u32 {
            let fails = n % 3 == 0;
            let params = ApiValue::map([
                ("queued", ApiValue::Bool(n % 2 == 0)),
                ("fails", ApiValue::Bool(fails)),
            ]);
            let applied = trigger_wire_command(&mut world, "SettlingProbe", params, SessionId(7));
            assert_eq!(applied, if fails { Err("no".to_owned()) } else { Ok(()) });
        }
        assert!(
            world.resource::<CommandResults>().get(unread).is_some(),
            "outcomes of network commands displaced one a local caller still waits for"
        );
    }

    #[test]
    fn vessel_inputs_roundtrip() {
        let message = VesselInputsMsg {
            scope: crate::scope::WireSceneScope::Twin { mount_id: 3 },
            vessels: vec![(2, vec![("brake".to_owned(), 1.0)]), (9, Vec::new())],
        };
        let bytes = serialize_env(&SyncEnvelope::VesselInputs(message.clone())).unwrap();
        match deserialize_env(&bytes) {
            Some(SyncEnvelope::VesselInputs(decoded)) => assert_eq!(decoded, message),
            other => panic!("unexpected envelope {other:?}"),
        }
    }

    #[test]
    fn a_peer_gets_a_wheel_rate_when_it_changes_or_is_due() {
        let spin = |rate: f32| HostWheelSpin { carrier: 1, rate };
        let near = HashSet::from([1]);
        let mut spins = HashMap::from([(10, spin(2.0))]);
        let mut digest = HashMap::new();
        let mut sent = |set: &HashSet<u64>, spins: &HashMap<u64, HostWheelSpin>, now: f64| {
            diff_peer_wheel_spins(set, spins, &mut digest, now, 1.0)
                .into_iter()
                .map(|wheel| wheel.rate)
                .collect::<Vec<_>>()
        };
        assert_eq!(sent(&near, &spins, 0.0), [2.0]);
        assert!(sent(&near, &spins, 0.1).is_empty());
        spins.insert(10, spin(2.5));
        assert_eq!(sent(&near, &spins, 0.2), [2.5]);
        assert_eq!(sent(&near, &spins, 2.0), [2.5]);
        // Out of interest nothing is sent; on return the rate is sent afresh.
        assert!(sent(&HashSet::new(), &spins, 2.1).is_empty());
        assert_eq!(sent(&near, &spins, 2.2), [2.5]);
    }

    #[test]
    fn command_envelope_with_string_payload_roundtrips() {
        // Guards the bincode gotcha: `SyncCommand.data` must be a JSON *String*, not a
        // `serde_json::Value` — bincode is not self-describing and cannot deserialize a
        // `Value` (`deserialize_any`), which would silently drop every command
        // (possession/drive) over the wire while snapshots kept working.
        let payload = r#"{"forward":1.0,"steer":-0.5}"#;
        let env = SyncEnvelope::Command(Mutation::local(SyncCommand {
            type_name: "SetPorts".to_string(),
            data: payload.to_string(),
        }));
        let bytes = serialize_env(&env).expect("serialize");
        let back = deserialize_env(&bytes).expect("deserialize");
        match back {
            SyncEnvelope::Command(m) => {
                assert_eq!(m.payload.type_name, "SetPorts");
                assert_eq!(m.payload.data, payload);
                // The apply path re-parses the text to a Value; confirm it still does.
                let v: serde_json::Value = serde_json::from_str(&m.payload.data).unwrap();
                assert_eq!(v["forward"], 1.0);
            }
            _ => panic!("wrong variant after round-trip"),
        }
    }

    #[test]
    fn wire_command_gate_rejects_undeclared_and_local_types() {
        let mut channels = SyncChannelRegistry::default();
        channels.0.insert("Allowed".into(), SyncChannel::CommandBus);
        channels.0.insert("Local".into(), SyncChannel::Local);
        assert!(is_declared_wire_command(&channels, "Allowed"));
        assert!(!is_declared_wire_command(&channels, "Local"));
        assert!(!is_declared_wire_command(&channels, "Exit"));
    }

    #[test]
    fn despawn_envelope_roundtrips() {
        // B5: the despawn-replication envelope must survive the wire codec.
        let env = SyncEnvelope::Despawn(DespawnReplicationMsg {
            scope: crate::scope::WireSceneScope::Application,
            gid: 0x00AB_CDEF,
        });
        let back = deserialize_env(&serialize_env(&env).expect("serialize")).expect("deserialize");
        match back {
            SyncEnvelope::Despawn(d) => assert_eq!(d.gid, 0x00AB_CDEF),
            _ => panic!("wrong variant after round-trip"),
        }
    }

    #[test]
    fn despawn_appended_last_keeps_discriminants_stable() {
        // The bincode codec is positional: the variant's INDEX in `SyncEnvelope`
        // is the discriminant on the wire. `Despawn` was deliberately appended
        // LAST so it doesn't shift any pre-existing variant's discriminant (which
        // would silently break a version-skewed peer). Lock that: Handshake stays
        // at index 3, Despawn at 7. A mid-enum insert shifts them and fails here.
        //
        // Encoding is bincode 2 `standard()` — varint, so an index < 128 is a
        // SINGLE leading byte (see `shared::serialize_env`). These asserts used to
        // expect a 4-byte fixint (`[3,0,0,0]`), which was bincode 1's `serialize()`;
        // the crate moved to bincode 2 and the stale premise went unnoticed because
        // the `networking` feature was outside the built feature set.
        assert_eq!(
            discriminant_of(&SyncEnvelope::Handshake(HandshakeMsg {
                session: 1,
                tick: 2,
                journal_author: "net-session-0000000000000001".into(),
                wire_version: WIRE_VERSION,
            })),
            3,
            "Handshake discriminant moved"
        );
        assert_eq!(
            discriminant_of(&SyncEnvelope::Despawn(DespawnReplicationMsg {
                scope: crate::scope::WireSceneScope::Application,
                gid: 9
            })),
            7,
            "Despawn must not move (it is no longer last — see `JournalBatch`)"
        );
    }

    /// **Review N4 — the wire has a version now, because the codec is positional.**
    /// `bincode` does not fail on a field-layout mismatch; it decodes WRONG, field for
    /// field. A stale cached wasm bundle against a fresh host mis-reads
    /// `SnapshotEntry`, and the garbage `cell` it lands on is multiplied by
    /// `cell_edge` — every body teleports by kilometres, silently. The discriminant
    /// tests above lock variant ORDER; nothing detected field-layout skew at all.
    ///
    /// This test locks the two halves of the fix: the handshake CARRIES the version
    /// through the codec, and a peer speaking a different one is detectable (the
    /// client refuses the session in `drain_sync_inbox`).
    #[test]
    fn handshake_carries_the_wire_version_and_detects_skew() {
        let env = SyncEnvelope::Handshake(HandshakeMsg {
            session: 42,
            tick: 7,
            journal_author: "net-session-000000000000002a".into(),
            wire_version: WIRE_VERSION,
        });
        let back = deserialize_env(&serialize_env(&env).expect("serialize")).expect("deserialize");
        match back {
            SyncEnvelope::Handshake(h) => {
                assert_eq!(h.session, 42);
                assert_eq!(h.tick, 7);
                assert_eq!(
                    h.wire_version, WIRE_VERSION,
                    "the version must survive the codec"
                );
            }
            _ => panic!("wrong variant after round-trip"),
        }

        assert!(super::validate_wire_version(WIRE_VERSION).is_ok());
        for version in [0, WIRE_VERSION - 1, WIRE_VERSION + 1, u32::MAX] {
            let error = super::validate_wire_version(version).unwrap_err();
            assert!(error.contains(&format!(
                "wire version {version} is unsupported; expected {WIRE_VERSION}"
            )));
        }
    }

    /// The chunked journal replay (review N5) rides a NEW envelope variant, appended
    /// last so no existing discriminant shifts.
    #[test]
    fn journal_batch_is_appended_last() {
        let last = discriminant_of(&SyncEnvelope::JournalBatch(Vec::new()));
        let run_status = discriminant_of(&SyncEnvelope::RunStatus(RunStatusMsg {
            scope: crate::scope::WireSceneScope::Application,
            experiment_id: [0u8; 16],
            phase: 0,
            t_current: 0.0,
            wall_time_ms: 0,
            error: String::new(),
        }));
        assert!(
            last > run_status,
            "JournalBatch must be appended AFTER every existing variant \
             (positional codec): got {last} vs RunStatus {run_status}"
        );
    }

    /// The wire discriminant of `env`: the leading varint byte written by
    /// [`serialize_env`]. Only valid while the enum has < 128 variants — past
    /// that a varint spills to a second byte and this must grow a decoder.
    fn discriminant_of(env: &SyncEnvelope) -> u8 {
        let bytes = serialize_env(env).expect("serialize");
        assert!(!bytes.is_empty(), "empty envelope encoding");
        bytes[0]
    }

    #[test]
    fn command_refusal_roundtrips_as_the_last_variant() {
        let refused = CommandRefusedMsg {
            op_id: OpId::new(),
            command: "AcquireControl".into(),
            reason: "held by another session".into(),
        };
        let env = SyncEnvelope::CommandRefused(refused.clone());
        let bytes = serialize_env(&env).expect("serialize");
        match deserialize_env(&bytes).expect("deserialize") {
            SyncEnvelope::CommandRefused(decoded) => assert_eq!(decoded, refused),
            other => panic!("decoded {other:?}"),
        }
        // Appended after `TimeTransport`, so no earlier discriminant moved.
        let transport = SyncEnvelope::TimeTransport(TimeTransportMsg {
            playing: true,
            rate: 1.0,
        });
        assert_eq!(discriminant_of(&env), discriminant_of(&transport) + 1);
    }

    /// A Twin's rule can keep remote sessions to the authored controls of vehicles.
    #[test]
    fn a_rule_keeps_remote_sessions_to_the_controls_of_a_vehicle() {
        struct ControlsOnly;
        impl lunco_hooks::ScriptHook for ControlsOnly {
            fn invoke(
                &self,
                invocation: &lunco_hooks::HookInvocation<'_>,
            ) -> lunco_hooks::HookResult {
                use lunco_core_session::capability::{CONTROL_ANYTHING, WRITE_ANY_PORT};
                let asked = invocation.args[0]
                    .get("capability")
                    .and_then(lunco_hooks::HookValue::as_str)
                    .unwrap_or("");
                Ok(lunco_hooks::HookValue::Bool(
                    asked != CONTROL_ANYTHING && asked != WRITE_ANY_PORT,
                ))
            }
        }
        let mut world = World::new();
        world.init_resource::<lunco_hooks::HookRegistry>();
        world.init_resource::<lunco_core_session::SessionRbac>();
        world.init_resource::<lunco_core_session::ControlPathRegistry>();
        world.init_resource::<SessionRegistry>();
        let controls = lunco_control_core::ControlBinding::from_intent_entries(&[(
            "forward".into(),
            "throttle".into(),
            1.0,
        )])
        .unwrap();
        let rover = world.spawn((GlobalEntityId::from_raw(4), controls)).id();
        let company = world.spawn(GlobalEntityId::from_raw(5)).id();
        let acquire = |target| lunco_control_core::AcquireControl {
            source: None,
            target,
            bind_camera: false,
        };
        let write = |target, port: &str| lunco_cosim_core::commands::SetPorts {
            target,
            writes: vec![(port.to_owned(), 1.0)],
            seq: 1,
            tick: 0,
            producer_id: None,
        };
        let asked = |world: &World, command: &dyn PartialReflect, name: &str| {
            authorize_beyond_controls(world, command, name, SessionId(7)).is_ok()
        };
        assert!(
            asked(&world, &acquire(company), "AcquireControl")
                && asked(&world, &write(company, "cash"), "SetPorts"),
            "without a rule nothing changes"
        );

        world
            .resource::<lunco_hooks::HookRegistry>()
            .register(lunco_hooks::RegisteredHook {
                id: lunco_core_session::AUTHORIZE_HOOK.into(),
                backend: "rust".into(),
                deterministic: false,
                hook: std::sync::Arc::new(ControlsOnly),
            });
        assert!(asked(&world, &acquire(rover), "AcquireControl"));
        assert!(asked(&world, &write(rover, "throttle"), "SetPorts"));
        assert!(!asked(&world, &write(rover, "dig_x"), "SetPorts"));
        let release = lunco_cosim_core::commands::ReleasePort {
            target: rover,
            name: "dig_x".into(),
            seq: 1,
            tick: 0,
            producer_id: None,
        };
        assert!(!asked(&world, &release, "ReleasePort"));
        assert!(!asked(&world, &acquire(company), "AcquireControl"));
        assert!(!asked(&world, &write(company, "cash"), "SetPorts"));
        let claim = lunco_core_session::commands::ClaimControl { target: company };
        assert!(!asked(&world, &claim, "ClaimControl"));
    }

    /// The host reports each paused system once with all of its members, in an
    /// order that does not depend on the query's.
    #[test]
    fn paused_systems_group_their_members_and_roundtrip() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        for (gid, detail) in [(9, "rover A"), (4, "rover B"), (2, "rover A")] {
            world.spawn((
                GlobalEntityId::from_raw(gid),
                lunco_core::SimulationObjectPaused {
                    condition: "structural-crash".into(),
                    detail: detail.into(),
                },
            ));
        }
        world.spawn(GlobalEntityId::from_raw(7));
        let systems = world
            .run_system_once(
                |paused: Query<(&GlobalEntityId, &lunco_core::SimulationObjectPaused)>| {
                    paused_system_entries(&paused)
                },
            )
            .unwrap();
        let listed: Vec<_> = systems
            .iter()
            .map(|system| (system.detail.as_str(), system.members.as_slice()))
            .collect();
        assert_eq!(listed, [("rover A", &[2, 9][..]), ("rover B", &[4][..])]);

        let message = PausedSystemsMsg {
            scope: crate::scope::WireSceneScope::Twin { mount_id: 3 },
            systems,
        };
        let env = SyncEnvelope::PausedSystems(message.clone());
        let bytes = serialize_env(&env).expect("serialize");
        match deserialize_env(&bytes).expect("deserialize") {
            SyncEnvelope::PausedSystems(decoded) => assert_eq!(decoded, message),
            other => panic!("decoded {other:?}"),
        }
    }

    #[test]
    fn scenario_variants_keep_their_discriminants() {
        // Same positional-bincode rule as `Despawn` (and the same single-byte
        // varint discriminant — see `discriminant_of`): the scenario variants are
        // appended after `UserView` (index 8) so no prior discriminant shifts.
        // Lock the indices so a future mid-enum insert fails loudly instead of
        // silently breaking a version-skewed peer (stale wasm bundle vs fresh host).
        let manifest =
            SyncEnvelope::ScenarioManifest(lunco_networking_scenario::ScenarioManifestMsg {
                mount_id: 1,
                scenario_id: [0u8; 16],
                revision: [0u8; 32],
                name: String::new(),
                default_scene: None,
                assets: Vec::new(),
                journal_head: None,
                asset_base_url: None,
                twin_scene: None,
            });
        assert_eq!(
            discriminant_of(&manifest),
            9,
            "ScenarioManifest must be index 9"
        );

        assert_eq!(
            discriminant_of(&SyncEnvelope::AssetRequest(
                lunco_networking_scenario::AssetRequestMsg {
                    missing: Vec::new(),
                }
            )),
            10,
            "AssetRequest must be index 10"
        );

        assert_eq!(
            discriminant_of(&SyncEnvelope::AssetChunk(
                lunco_networking_scenario::AssetChunkMsg {
                    cid: Vec::new(),
                    offset: 0,
                    total: 0,
                    data: Vec::new(),
                },
            )),
            11,
            "AssetChunk must be index 11"
        );

        assert_eq!(
            discriminant_of(&SyncEnvelope::AssetHave(
                lunco_networking_scenario::AssetHaveMsg { cid: Vec::new() },
            )),
            12,
            "AssetHave must be index 12"
        );

        assert_eq!(
            discriminant_of(&SyncEnvelope::JournalEntry(JournalEntryMsg {
                scope: crate::scope::WireSceneScope::Application,
                json: String::new()
            })),
            13,
            "JournalEntry must be index 13"
        );
    }

    /// A `JournalEntry` round-trips through the JSON-in-bincode envelope — the
    /// `serde_json::Value` inside an `Op` (which plain bincode can't carry)
    /// survives because the entry travels as a JSON string.
    #[test]
    fn journal_entry_envelope_roundtrips() {
        use lunco_twin_journal::{
            AuthorId, AuthorTag, DomainKind, EntryId, EntryKind, JournalEntry, TwinId,
        };
        let entry = JournalEntry {
            id: EntryId {
                author: AuthorId::new("peer"),
                lamport: 7,
            },
            parents: vec![EntryId {
                author: AuthorId::local(),
                lamport: 3,
            }],
            author: AuthorTag {
                user: "peer".into(),
                tool: "remote".into(),
            },
            at_ms: 42,
            twin: TwinId::new("t"),
            doc: lunco_doc::DocumentId::new(1),
            // The Op carries `serde_json::Value` payloads — the exact shape plain
            // bincode chokes on; the JSON-string envelope handles it.
            kind: EntryKind::Op {
                domain: DomainKind::Usd,
                op: serde_json::json!({ "SetTranslate": { "path": "/World/rover", "value": [1.0, 2.0, 3.0] } }),
                inverse: serde_json::json!({ "SetTranslate": { "path": "/World/rover", "value": [0.0, 0.0, 0.0] } }),
            },
            change_set: None,
        };
        let msg = JournalEntryMsg {
            scope: crate::scope::WireSceneScope::Application,
            json: serde_json::to_string(&entry).unwrap(),
        };
        let bytes = serialize_env(&SyncEnvelope::JournalEntry(msg)).expect("serialize");
        let back = deserialize_env(&bytes).expect("deserialize");
        let SyncEnvelope::JournalEntry(m) = back else {
            panic!("wrong variant");
        };
        let round: JournalEntry = serde_json::from_str(&m.json).unwrap();
        assert_eq!(round.id, entry.id);
        assert_eq!(round.parents, entry.parents);
        match round.kind {
            EntryKind::Op { domain, op, .. } => {
                assert_eq!(domain, DomainKind::Usd);
                assert_eq!(op["SetTranslate"]["value"][0], 1.0);
            }
            _ => panic!("expected Op"),
        }
    }

    #[test]
    fn scenario_manifest_envelope_roundtrips() {
        use lunco_networking_scenario::{
            ScenarioAsset, ScenarioManifestMsg, cid_for_content, scenario_revision,
        };
        // A realistic manifest: two assets with real CIDs + a computed revision.
        let assets = vec![
            ScenarioAsset {
                path: "scenes/main.usda".into(),
                cid: cid_for_content(b"#usda 1.0\n").to_bytes(),
                size: 10,
                media_type: Some("model/vnd.usd".into()),
            },
            ScenarioAsset {
                path: "assets/rover.glb".into(),
                cid: cid_for_content(b"glb bytes").to_bytes(),
                size: 9,
                media_type: None,
            },
        ];
        let rev = scenario_revision(&assets);
        let env = SyncEnvelope::ScenarioManifest(ScenarioManifestMsg {
            mount_id: 1,
            scenario_id: [0xAB; 16],
            revision: rev,
            name: "lunar_base".into(),
            default_scene: Some("scenes/main.usda".into()),
            assets,
            journal_head: Some(lunco_networking_scenario::ScenarioJournalHead {
                author: "host".into(),
                lamport: 7,
            }),
            asset_base_url: Some("http://10.0.0.5:5889/assets/".into()),
            twin_scene: Some("sandbox_scene.usda".into()),
        });
        let back = deserialize_env(&serialize_env(&env).expect("serialize")).expect("deserialize");
        match back {
            SyncEnvelope::ScenarioManifest(m) => {
                assert_eq!(m.scenario_id, [0xAB; 16]);
                assert_eq!(m.revision, rev);
                assert_eq!(m.name, "lunar_base");
                assert_eq!(m.default_scene.as_deref(), Some("scenes/main.usda"));
                assert_eq!(m.assets.len(), 2);
                // The CIDs survive the round-trip verbatim (canonical bytes).
                assert_eq!(m.assets[0].path, "scenes/main.usda");
                assert_eq!(m.assets[0].cid.len(), 36);
                assert_eq!(m.assets[1].size, 9);
                // The bytes-plane endpoint survives the round-trip (appended last,
                // so the positional bincode layout of the older fields is unchanged).
                assert_eq!(
                    m.asset_base_url.as_deref(),
                    Some("http://10.0.0.5:5889/assets/")
                );
            }
            _ => panic!("wrong variant after round-trip"),
        }
    }

    #[test]
    fn dedup_keys_on_origin_and_op_id() {
        // B1: the dedup set is keyed on (origin, op_id), not op_id alone — two peers
        // that independently mint the same op_id (the hardcoded-seed collision) must
        // NOT clobber each other, while a true replay of the same (origin, op_id) is
        // still dropped.
        let mut dedup = SyncDedup::default();
        let (a, b, op) = (SessionId(1), SessionId(2), OpId(42));
        assert!(dedup.check_and_insert(a, op), "first (a,42) is new");
        assert!(
            !dedup.check_and_insert(a, op),
            "replay of (a,42) is a duplicate"
        );
        assert!(
            dedup.check_and_insert(b, op),
            "same op_id from a DIFFERENT origin is NOT a dup"
        );
        assert!(
            !dedup.check_and_insert(b, op),
            "replay of (b,42) is a duplicate"
        );
    }

    #[test]
    fn dedup_window_is_per_peer_isolated() {
        // Per-peer windows: a chatty peer flooding op_ids must NOT evict another
        // peer's recent op from the dedup window (the global-FIFO bug). `b`'s op
        // survives `a` overflowing its own window many times over.
        let mut dedup = SyncDedup {
            per_origin: HashMap::new(),
            cap: 8,
        };
        let (a, b) = (SessionId(1), SessionId(2));
        assert!(dedup.check_and_insert(b, OpId(7)), "b's op is new");
        for i in 0..1000 {
            dedup.check_and_insert(a, OpId(i)); // a floods, evicting only a's own window
        }
        assert!(
            !dedup.check_and_insert(b, OpId(7)),
            "b's op still remembered despite a flooding — windows are independent"
        );
    }

    #[test]
    fn dedup_forget_drops_origin_window() {
        // On disconnect the host forgets a session's window; a same-id reconnect
        // therefore starts fresh (and its op_ids restart from new entropy anyway).
        let mut dedup = SyncDedup::default();
        let (a, op) = (SessionId(1), OpId(42));
        assert!(dedup.check_and_insert(a, op));
        assert!(!dedup.check_and_insert(a, op), "still a dup before forget");
        dedup.forget(a);
        assert!(dedup.check_and_insert(a, op), "fresh window after forget");
    }
}

/// B4 Phase 1 verification: the AOI interest rule (`compute_interest_sets`) and the
/// per-peer snapshot diff (`diff_peer_batch`) — the two pure cores the routing flip
/// rides on. Covers the three goals the routing change must not break: correct cull,
/// owned/predict force-include surviving `R_exit`, and fail-open never blinding a peer.
#[cfg(test)]
mod aoi {
    use super::*;

    // Default radii: enter 1000, exit 1500, predict 1500 (the shipped `NetworkConfig`).
    const R_ENTER: f32 = 1000.0;
    const R_EXIT: f32 = 1500.0;
    const R_PRED: f32 = 1500.0;

    fn pos_at(x: f32) -> DVec3 {
        DVec3::new(f64::from(x), 0.0, 0.0)
    }

    /// Run `compute_interest_sets` for ONE session with the given world, no hysteresis
    /// history. Returns that session's interest set.
    fn interest_for(
        session: SessionId,
        positions: &HashMap<u64, DVec3>,
        dynamic: &HashSet<u64>,
        table: &[(u64, u64)],
        view_centers: &HashMap<SessionId, DVec3>,
        radius: f32,
        exit_radius: f32,
        predict_radius: f32,
    ) -> HashSet<u64> {
        compute_interest_sets(
            &[session],
            positions,
            dynamic,
            table,
            view_centers,
            &Default::default(),
            &HashMap::new(),
            radius,
            exit_radius,
            predict_radius,
        )
        .remove(&session)
        .unwrap_or_default()
    }

    #[test]
    fn culls_distant_keeps_near() {
        // Peer possesses gid 1 at the origin (its view center). gid 2 sits inside the
        // enter radius → relevant; gid 3 far outside the exit radius → culled.
        let peer = SessionId(10);
        let positions = HashMap::from([(1, pos_at(0.0)), (2, pos_at(500.0)), (3, pos_at(3000.0))]);
        let table = [(1u64, peer.0)];
        let set = interest_for(
            peer,
            &positions,
            &HashSet::new(),
            &table,
            &HashMap::new(),
            R_ENTER,
            R_EXIT,
            R_PRED,
        );
        assert!(set.contains(&1), "owned vehicle always in");
        assert!(set.contains(&2), "near body within enter radius is in");
        assert!(!set.contains(&3), "far body is culled");
    }

    #[test]
    fn owned_force_included_past_exit_radius() {
        // The peer owns TWO bodies: gid 1 at origin (becomes the center) and gid 2 far
        // beyond R_exit. Owned bodies must be force-included regardless of distance, so
        // a driver never loses its own vehicle (no reconciliation pop on return). An
        // unowned body at the same far distance is still culled.
        let peer = SessionId(10);
        let positions = HashMap::from([(1, pos_at(0.0)), (2, pos_at(9000.0)), (3, pos_at(9000.0))]);
        let table = [(1u64, peer.0), (2u64, peer.0)];
        let set = interest_for(
            peer,
            &positions,
            &HashSet::new(),
            &table,
            &HashMap::new(),
            R_ENTER,
            R_EXIT,
            R_PRED,
        );
        assert!(set.contains(&2), "owned-but-far body is force-included");
        assert!(!set.contains(&3), "unowned far body is culled");
    }

    #[test]
    fn hysteresis_band_depends_on_previous_membership() {
        // A body in the enter<dist<exit band (1200, between 1000 and 1500): excluded
        // when it wasn't already relevant (must cross the enter radius to join), kept
        // when it was (stays until it passes the exit radius). This is the anti-flap
        // hysteresis — the same position yields opposite membership by history.
        let peer = SessionId(10);
        let positions = HashMap::from([(1, pos_at(0.0)), (2, pos_at(1200.0))]);
        let table = [(1u64, peer.0)];

        // No history → gid 2 does not join (past enter radius 1000).
        let cold = compute_interest_sets(
            &[peer],
            &positions,
            &HashSet::new(),
            &table,
            &HashMap::new(),
            &Default::default(),
            &HashMap::new(),
            R_ENTER,
            R_EXIT,
            R_PRED,
        );
        assert!(
            !cold[&peer].contains(&2),
            "outside enter radius, not previously in → excluded"
        );

        // gid 2 already relevant → kept (1200 < exit 1500).
        let prev = HashMap::from([(peer, HashSet::from([2u64]))]);
        let warm = compute_interest_sets(
            &[peer],
            &positions,
            &HashSet::new(),
            &table,
            &HashMap::new(),
            &Default::default(),
            &prev,
            R_ENTER,
            R_EXIT,
            R_PRED,
        );
        assert!(
            warm[&peer].contains(&2),
            "in-band body stays until it passes exit radius"
        );
    }

    #[test]
    fn predicted_free_dynamic_force_included() {
        // Tight exit radius so the spatial test alone would cull gid 2 and 3 (both at
        // 1400). gid 2 is an ownerless Dynamic body (predict candidate) within the
        // predict radius → force-kept; gid 3 (non-dynamic) → culled.
        let peer = SessionId(10);
        let positions = HashMap::from([(1, pos_at(0.0)), (2, pos_at(1400.0)), (3, pos_at(1400.0))]);
        let table = [(1u64, peer.0)];
        let dynamic = HashSet::from([2u64]);
        let set = interest_for(
            peer,
            &positions,
            &dynamic,
            &table,
            &HashMap::new(),
            R_ENTER,
            1100.0, // exit radius below 1400 so spatial can't keep these
            R_PRED, // 1500 > 1400
        );
        assert!(
            set.contains(&2),
            "predicted free Dynamic within predict radius is force-kept"
        );
        assert!(
            !set.contains(&3),
            "non-dynamic body at same distance is culled"
        );
    }

    #[test]
    fn no_center_fails_open() {
        // Peer owns nothing and never reported a view center → interested in EVERY live
        // body (fail-open), so the cull can never blind a client.
        let peer = SessionId(10);
        let positions = HashMap::from([(1, pos_at(0.0)), (2, pos_at(9000.0)), (3, pos_at(50.0))]);
        let set = interest_for(
            peer,
            &positions,
            &HashSet::new(),
            &[],             // owns nothing
            &HashMap::new(), // no report
            R_ENTER,
            R_EXIT,
            R_PRED,
        );
        assert_eq!(
            set,
            positions.keys().copied().collect::<HashSet<_>>(),
            "fail-open = all bodies"
        );
    }

    /// **Review N5.** Fail-open must not mean "replicate the whole scene". It is the
    /// state of every connect's first ~200 ms, and the PERMANENT state of a free
    /// observer whose `UserView` reports drop (they ride the lossy `ControlStream`)
    /// — so on a large scene it silently reinstated full-scene replication for the
    /// peer that can least afford it. It is now capped, deterministically, and the
    /// peer's own vessels are still never culled.
    #[test]
    fn fail_open_is_capped_on_a_large_scene() {
        let peer = SessionId(10);
        let n = FAIL_OPEN_CAP as u64 * 3;
        let mut positions: HashMap<u64, DVec3> =
            (0..n).map(|g| (g, pos_at(g as f32 * 10.0))).collect();
        // The peer owns one body way out past everything else.
        let owned_gid = 999_999u64;
        positions.insert(owned_gid, pos_at(1.0e6));

        let set = interest_for(
            peer,
            &positions,
            &HashSet::new(),
            &[],             // owns nothing *positioned* — see below; center still unknown…
            &HashMap::new(), // …and no view report → fail-open
            R_ENTER,
            R_EXIT,
            R_PRED,
        );
        assert!(
            set.len() <= FAIL_OPEN_CAP,
            "a centerless peer must not be fed the whole scene: {} > {FAIL_OPEN_CAP}",
            set.len()
        );
        assert!(
            !set.is_empty(),
            "…but it must still see something (fail OPEN, not closed)"
        );

        // Determinism: the same world yields the same capped set every recompute
        // (otherwise the peer would churn re-baselines).
        let again = interest_for(
            peer,
            &positions,
            &HashSet::new(),
            &[],
            &HashMap::new(),
            R_ENTER,
            R_EXIT,
            R_PRED,
        );
        assert_eq!(
            set, again,
            "the capped fail-open set must be stable across recomputes"
        );
    }

    /// The cap never costs a peer its OWN vessel — but note that owning a positioned
    /// body gives the host a center, so this only bites for an owned body with no
    /// known position. Force-include holds either way.
    #[test]
    fn fail_open_cap_never_drops_the_peers_own_vessels() {
        let peer = SessionId(10);
        let n = FAIL_OPEN_CAP as u64 * 2;
        let positions: HashMap<u64, DVec3> = (0..n).map(|g| (g, pos_at(g as f32 * 10.0))).collect();
        // Owned gid that has no entry in `positions` → no derivable center → fail-open.
        let owned_gid = 888_888u64;
        let set = interest_for(
            peer,
            &positions,
            &HashSet::new(),
            &[(owned_gid, peer.0)],
            &HashMap::new(),
            R_ENTER,
            R_EXIT,
            R_PRED,
        );
        assert!(
            set.contains(&owned_gid),
            "the peer's own vessel survives the cap"
        );
        assert!(set.len() <= FAIL_OPEN_CAP + 1);
    }

    #[test]
    fn reported_view_center_drives_cull_for_free_observer() {
        // A non-possessing observer reports a view center at x=5000. Bodies are culled
        // relative to THAT, not the origin: gid 2 near the report is in, gid 3 near the
        // origin (far from the report) is out.
        let peer = SessionId(10);
        let positions = HashMap::from([(2, pos_at(5200.0)), (3, pos_at(0.0))]);
        let view_centers = HashMap::from([(peer, pos_at(5000.0))]);
        let set = interest_for(
            peer,
            &positions,
            &HashSet::new(),
            &[], // owns nothing → uses the report
            &view_centers,
            R_ENTER,
            R_EXIT,
            R_PRED,
        );
        assert!(
            set.contains(&2),
            "body near the reported center is relevant"
        );
        assert!(
            !set.contains(&3),
            "body far from the reported center is culled"
        );
    }

    #[test]
    fn local_session_excluded() {
        // The host's own LOCAL session is never a remote peer and gets no interest set.
        let out = compute_interest_sets(
            &[SessionId::LOCAL, SessionId(10)],
            &HashMap::from([(1, pos_at(0.0))]),
            &HashSet::new(),
            &[(1u64, 10)],
            &HashMap::new(),
            &Default::default(),
            &HashMap::new(),
            R_ENTER,
            R_EXIT,
            R_PRED,
        );
        assert!(!out.contains_key(&SessionId::LOCAL), "LOCAL is skipped");
        assert!(out.contains_key(&SessionId(10)), "remote peer is present");
    }

    // ── diff_peer_batch (per-peer send decision) ──────────────────────────────

    fn entry(gid: u64, x: i32, seq: u32) -> SnapshotEntry {
        SnapshotEntry {
            gid,
            position_m: [f64::from(x), 0.0, 0.0],
            rotation: Quat::IDENTITY.to_array(),
            lv: [0.0; 3],
            av: [0.0; 3],
            last_input_seq: seq,
            input_steps: 4,
        }
    }

    #[test]
    fn diff_sends_soft_enter_baseline_then_stays_quiet() {
        let entries = HashMap::from([(1u64, entry(1, 10, 0)), (2u64, entry(2, 20, 0))]);
        let set = HashSet::from([1u64, 2u64]);
        let mut digest = HashMap::new();

        // First assemble: peer has nothing → both sent (soft-enter baseline).
        let first = diff_peer_batch(&set, &entries, &mut digest, 0.0, 2.0);
        assert_eq!(first.len(), 2, "both bodies sent as baseline");

        // Nothing changed → empty batch (no redundant resend).
        let second = diff_peer_batch(&set, &entries, &mut digest, 0.0, 2.0);
        assert!(second.is_empty(), "unchanged bodies are not re-sent");
    }

    #[test]
    fn diff_resends_only_changed_pose_or_ack() {
        let mut entries = HashMap::from([(1u64, entry(1, 10, 0)), (2u64, entry(2, 20, 0))]);
        let set = HashSet::from([1u64, 2u64]);
        let mut digest = HashMap::new();
        let _ = diff_peer_batch(&set, &entries, &mut digest, 0.0, 2.0); // prime

        // gid 1 moves; gid 2's ack advances while its pose is unchanged (stall ack).
        entries.insert(1, entry(1, 11, 0));
        entries.insert(2, entry(2, 20, 5));
        let batch = diff_peer_batch(&set, &entries, &mut digest, 0.0, 2.0);
        let gids: HashSet<u64> = batch.iter().map(|e| e.gid).collect();
        assert_eq!(
            gids,
            HashSet::from([1, 2]),
            "moved body AND ack-advanced body both resent"
        );

        // Stable again → quiet.
        assert!(diff_peer_batch(&set, &entries, &mut digest, 0.0, 2.0).is_empty());
    }

    #[test]
    fn network_timing_outside_its_range_is_refused() {
        use lunco_settings::SettingsSection;
        let defaults = NetworkTimingSettings::default();
        assert_eq!(defaults.validate_section(), Ok(()));
        // A partial section keeps the other timings at their defaults.
        let widened: NetworkTimingSettings =
            serde_json::from_str(r#"{"control_silence_secs": 4.0}"#).unwrap();
        assert_eq!(defaults.control_silence_secs, 1.5);
        assert_eq!(widened.validate_section(), Ok(()));
        assert_eq!(
            widened,
            NetworkTimingSettings {
                control_silence_secs: 4.0,
                ..defaults.clone()
            }
        );
        for refused in [
            NetworkTimingSettings {
                control_silence_secs: 10.0,
                ..defaults.clone()
            },
            NetworkTimingSettings {
                control_resend_secs: 0.0,
                ..defaults.clone()
            },
            NetworkTimingSettings {
                snapshot_refresh_secs: f64::NAN,
                ..defaults.clone()
            },
            NetworkTimingSettings {
                view_range_m: 0.0,
                ..defaults.clone()
            },
            NetworkTimingSettings {
                control_resend_secs: 2.0,
                control_resend_window_secs: 1.5,
                ..defaults.clone()
            },
        ] {
            assert!(refused.validate_section().is_err(), "{refused:?}");
        }
    }

    #[test]
    fn diff_resends_a_body_that_comes_to_rest_at_an_unchanged_pose() {
        let moving = SnapshotEntry {
            lv: [0.0, 0.04, 0.0],
            ..entry(1, 10, 0)
        };
        let mut entries = HashMap::from([(1u64, moving.clone())]);
        let set = HashSet::from([1u64]);
        let mut digest = HashMap::new();
        let _ = diff_peer_batch(&set, &entries, &mut digest, 0.0, 2.0); // prime

        // Another velocity at the same pose is not a change.
        entries.insert(
            1,
            SnapshotEntry {
                lv: [0.0, 0.02, 0.0],
                ..moving
            },
        );
        assert!(diff_peer_batch(&set, &entries, &mut digest, 0.0, 2.0).is_empty());

        // Coming to rest is: the peer would extrapolate the moving sample.
        entries.insert(1, entry(1, 10, 0));
        let batch = diff_peer_batch(&set, &entries, &mut digest, 0.0, 2.0);
        assert_eq!(batch.len(), 1);
        assert_eq!(batch[0].lv, [0.0; 3]);
        assert!(diff_peer_batch(&set, &entries, &mut digest, 0.0, 2.0).is_empty());
    }

    #[test]
    fn diff_soft_exit_evicts_then_re_enters_with_baseline() {
        let entries = HashMap::from([(1u64, entry(1, 10, 0)), (2u64, entry(2, 20, 0))]);
        let mut digest = HashMap::new();
        let _ = diff_peer_batch(
            &HashSet::from([1u64, 2u64]),
            &entries,
            &mut digest,
            0.0,
            2.0,
        ); // both known

        // gid 2 leaves interest → not sent, evicted from the digest (soft exit).
        let only1 = HashSet::from([1u64]);
        let exit_batch = diff_peer_batch(&only1, &entries, &mut digest, 0.0, 2.0);
        assert!(exit_batch.is_empty(), "soft exit sends nothing");
        assert!(!digest.contains_key(&2), "exited body evicted from digest");

        // gid 2 re-enters (unchanged pose) → re-sent as a fresh baseline, NOT silently
        // skipped (its client proxy was frozen and may need re-seeding).
        let both = HashSet::from([1u64, 2u64]);
        let reenter = diff_peer_batch(&both, &entries, &mut digest, 0.0, 2.0);
        assert_eq!(
            reenter.iter().map(|e| e.gid).collect::<Vec<_>>(),
            vec![2],
            "re-entry re-baselines gid 2"
        );
    }

    #[test]
    fn diff_resends_an_unchanged_pose_after_its_refresh_period() {
        // gid 16 has the shortest period (2.0 s); gid 15 the longest (about 2.94 s).
        let entries = HashMap::from([(16u64, entry(16, 10, 0)), (15u64, entry(15, 20, 0))]);
        let set = HashSet::from([16u64, 15u64]);
        let mut digest = HashMap::new();
        assert_eq!(
            diff_peer_batch(&set, &entries, &mut digest, 100.0, 2.0).len(),
            2
        );
        assert!(diff_peer_batch(&set, &entries, &mut digest, 101.9, 2.0).is_empty());

        let gids = |batch: Vec<SnapshotEntry>| batch.iter().map(|e| e.gid).collect::<Vec<_>>();
        assert_eq!(
            gids(diff_peer_batch(&set, &entries, &mut digest, 102.0, 2.0)),
            vec![16],
            "the two bodies do not refresh in the same batch"
        );
        assert_eq!(
            gids(diff_peer_batch(&set, &entries, &mut digest, 103.0, 2.0)),
            vec![15]
        );
        // A refresh restarts that body's period.
        assert!(diff_peer_batch(&set, &entries, &mut digest, 103.9, 2.0).is_empty());
        assert_eq!(
            gids(diff_peer_batch(&set, &entries, &mut digest, 104.0, 2.0)),
            vec![16]
        );
    }

    // ── UnackedControl (client resend of the newest control action) ─────────────

    fn unacked_action(seq: u32, now: f64) -> UnackedAction {
        UnackedAction {
            seq,
            channel: SyncChannel::ControlStream,
            envelope: SyncEnvelope::ScenarioWithdrawn {
                mount_id: seq.into(),
            },
            first_sent: now,
            last_sent: now,
        }
    }

    #[test]
    fn newest_control_action_is_resent_until_its_sequence_is_acknowledged() {
        let mut unacked = UnackedControl::default();
        unacked.track(None, 7, unacked_action(41, 10.0));
        // A newer action for the endpoint replaces the one before it.
        unacked.track(None, 7, unacked_action(42, 10.0));

        let (resend, expired) = unacked.due(10.125, 0.25, 5.0, |_| true);
        assert!(resend.is_empty() && expired.is_empty(), "not due yet");
        let (resend, _) = unacked.due(10.25, 0.25, 5.0, |_| true);
        assert_eq!(resend.len(), 1);
        assert!(unacked.due(10.375, 0.25, 5.0, |_| true).0.is_empty());

        // An acknowledgement of an earlier or a foreign sequence keeps it pending.
        unacked.acknowledge(7, 41);
        unacked.acknowledge(7, 5000);
        assert_eq!(unacked.due(10.5, 0.25, 5.0, |_| true).0.len(), 1);

        unacked.acknowledge(7, 42);
        assert!(unacked.due(10.75, 0.25, 5.0, |_| true).0.is_empty());
        assert!(unacked.actions.is_empty());
    }

    #[test]
    fn unacknowledged_control_stops_on_lost_ownership_window_or_new_connection() {
        let mut unacked = UnackedControl::default();
        unacked.track(None, 1, unacked_action(3, 0.0));
        unacked.track(None, 2, unacked_action(9, 0.0));

        // Endpoint 1 changed hands: dropped without a report.
        let (resend, expired) = unacked.due(1.0, 0.25, 5.0, |gid| gid == 2);
        assert_eq!((resend.len(), expired.len()), (1, 0));
        assert!(!unacked.actions.contains_key(&1));

        // Endpoint 2 was never acknowledged: reported once, then dropped.
        let (resend, expired) = unacked.due(5.0, 0.25, 5.0, |_| true);
        assert!(resend.is_empty());
        assert_eq!(expired, vec![(2, 9)]);
        assert!(unacked.actions.is_empty());

        // An action of another connection does not outlive it.
        unacked.track(None, 1, unacked_action(3, 0.0));
        unacked.track(
            Some(Entity::from_raw_u32(4).unwrap()),
            2,
            unacked_action(1, 0.0),
        );
        assert_eq!(unacked.actions.keys().copied().collect::<Vec<_>>(), vec![2]);
    }
}
