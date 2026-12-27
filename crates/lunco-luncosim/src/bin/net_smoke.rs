//! Headless networking smoke-test harness.
//!
//! Runs the *real* `LunCoNetworkingPlugin` (lightyear WebTransport + our
//! cert/handshake/ferry/codec/authority/snapshots) with no window or scene.
//!
//!   net_smoke --host 5888
//!   net_smoke --connect 127.0.0.1:5888
//!
//! The two processes must overlap (both self-exit after `RUN_SECS`). The harness
//! exercises the full **possess → drive → snapshot** loop *and* the
//! **exclusive-possession / ownership-sync** guarantees end-to-end, with two
//! rovers:
//!
//! - **G1** — the host claims it at startup (its own rover);
//! - **G2** — free; the client claims it after the handshake.
//!
//! - **G3** — free; the client claims and drives it until the host deletes it.
//!
//! After the handshake the client:
//!   1. possesses **G2** and **G3** (free → granted; host records the client as owner),
//!   2. *also* tries to possess **G1** (owned by the host → must be **denied**
//!      under the default `Exclusive` policy),
//!   3. drives **both** G1 and G2, then releases G2's named throttle input,
//!   4. submits stale, malformed and unauthorized control probes,
//!   5. writes two ports of G2 in one fixed tick, and replays those recorded
//!      frames through the prediction replay,
//!   6. loses G2 to a host takeover, reclaims it once it is free, and delivers a
//!      packet of its first possession,
//!   7. drives G2 again with one write a tick while the host ticks at a third of
//!      the client's rate, and stops it with a write whose first send is dropped.
//!
//! The host deletes G3 while client input for it is queued and G2 is being
//! driven, and later spawns a replacement with the same id. It records a
//! session-input capture for the whole run and replays the capture's records
//! beside its own integrator.
//!
//! The host authorizes each drive against ownership: G2's drives are applied (a
//! synthetic integrator moves it) and snapshotted back; G1's drives are
//! **rejected** (the client doesn't own it), so G1 never moves. The host also
//! broadcasts the authoritative ownership table, which the client adopts.
//!
//! Both peers also activate the SAME scripted (rhai) convergent **merge policy**
//! at startup, so the journal plane resolves concurrent edits (host's `H1`,
//! client's `C1`) via the hook — proving conflict resolution "in rhai" over the
//! real wire (the author-descending policy orders `["H1", "C1"]` where the
//! built-in key would give `["C1", "H1"]`).
//!
//! PASS (logged by the client as `[test] RESULT: PASS`) requires ALL of:
//!   - G2 proxy moved   (owned + driven + snapshot round-trip works);
//!   - G1 proxy did NOT move (unauthorized drive correctly rejected);
//!   - synced ownership shows G2 = me, G1 = host (`SessionId::LOCAL`);
//!   - named release is acknowledged, stops G2 and survives stale packets/replay;
//!   - shared client batches and undeclared wire batches reject without mutation;
//!   - the host's journal edit reached the client (journal-plane sync);
//!   - the scripted merge policy is active and drives the convergent order;
//!   - a completed, a refused and a faulted replay return the live clocks, and no
//!     solver step follows the fault;
//!   - the takeover retires the client's levels on G2 and keeps an unrelated hold;
//!   - the packet of the first possession is refused and the second possession drives;
//!   - the dropped stop is sent again and acknowledged.
//!
//! The host logs `[test] HOST RESULT: PASS` when ALL of these hold:
//!   - its capture holds the client's writes and releases, none of the refused
//!     actions, and the two partial writes at one tick;
//!   - the capture's records alone reproduce G2's position;
//!   - deleting G3 retired its queued inputs, its replacement stayed untouched,
//!     and G2's actions kept being committed through the deletion;
//!   - while it ticked slowly, G2's waiting input returned to its bound after
//!     every tick, every action of that drive was committed, and the stop was last.
//!
//! Everything on the wire — the command reflect round-trip, `Entity`↔
//! `GlobalEntityId` mapping, the avatar-strip, authority, ownership broadcast,
//! and the snapshot — is the production code path.

use bevy::app::AppExit;
use bevy::prelude::*;
use lunco_command_contracts::SessionId;
use lunco_doc::DocumentId;
use lunco_doc_bevy::JournalResource;
use lunco_networking::{LunCoNetworkingPlugin, NetworkMode};
use lunco_twin_journal::{AuthorId, AuthorTag, DomainKind, EntryKind, MergeStrategy, TwinId};

/// When (seconds) the host authors a journal edit — after the handshake so it
/// ships via the live `broadcast_journal_entries` tail (not the on-connect
/// full-journal replay), exercising the steady-state path.
const HOST_JOURNAL_AT: f32 = 3.0;
/// When (seconds) the client authors its journal edit (client→host upload).
const CLIENT_JOURNAL_AT: f32 = 5.0;

/// Each peer self-exits after this many seconds. Generous so the host stays up
/// well past the client's connect/handshake latency (the active-overlap window
/// must comfortably cover the possess→drive→snapshot exchange).
const RUN_SECS: f32 = 28.0;

/// Host-owned rover id (claimed by the host at startup).
const G1_GID: u64 = 0x00AB_C001;
/// Free rover id (claimed by the client after the handshake).
const G2_GID: u64 = 0x00AB_C002;
/// Despawn-test rover id: host spawns it (replicated), then despawns it mid-run;
/// the client must remove its proxy in response (B5 despawn replication).
const G3_GID: u64 = 0x00AB_C003;
/// Earliest time (seconds) the host deletes G3 — after the handshake + proxy
/// registration, well before `RUN_SECS` so the client observes the removal.
const G3_DESPAWN_AT: f32 = 8.0;
/// Throttle the client holds on G3 until the host deletes it.
const G3_THROTTLE: f64 = 0.3;

/// Client time (seconds) of the two partial writes of one tick, their values, and
/// when the client stops G2 again.
const PARTIAL_WRITES_AT: f32 = 12.0;
const PARTIAL_THROTTLE: f64 = 0.5;
const PARTIAL_STEER: f64 = 0.25;
const PARTIAL_STOP_AT: f32 = 13.0;
/// Client time (seconds) of the replay probe, after the stop was recorded.
const REPLAY_PROBE_AT: f32 = 13.5;
/// The host takes G2 this long after it saw the partial writes, holds it this
/// long, and then frees it.
const TAKEOVER_AFTER: f32 = 2.5;
const TAKEOVER_HELD: f32 = 2.0;
/// Level the client holds on G1, an endpoint the takeover does not touch.
const UNRELATED_HOLD: f64 = 0.1;
/// Throttle of the packet from the client's first possession of G2.
const LATE_PACKET_THROTTLE: f64 = 0.9876;
/// Throttle of the client's drive in its second possession of G2.
const REDRIVE_THROTTLE: f64 = 0.4;
/// Fixed ticks the client holds that level, one write each.
const REDRIVE_TICKS: u32 = 96;
/// The host's fixed rate while it sees that level: a third of the client's.
const SLOW_HOST_HZ: f64 = 64.0 / 3.0;
/// G2 actions the host must commit in the second after it deleted G3.
const DRIVEN_THROUGH_DELETE: usize = 48;
/// Kind of the fault the last replay probe raises in the exchange.
const REPLAY_EXCHANGE_FAULT: &str = "smoke-replay-exchange";

/// Cadence sub-test (proves the server-side input buffer): the client drives G2
/// with a **changing** throttle SWEEP, one seq-stamped `SetPorts` per fixed tick.
/// The host's `Update` is throttled below its fixed rate, so without the buffer
/// its `drain`+latch *subsamples* the sweep and its integrated distance falls
/// short of the client's ideal integral — the cadence divergence behind the
/// post-turn wobble. The production consumer commits one ordered input action
/// per fixed tick, with persistent levels owned by co-simulation.
///
/// Host `Update` target rate (below the 64 Hz fixed rate → forces subsampling).
const HOST_UPDATE_HZ: f64 = 40.0;
/// Peak forward speed at throttle 1.0 (matches `host_apply_and_integrate`).
const FWD_SPEED: f32 = 2.0;

/// Throttle for cadence tick `seq`: a positive sweep in [0.15, 1.0] (never 0 so G2
/// keeps moving forward for the existing "G2 moved" assert), value CHANGING every
/// tick so subsampling actually loses information.
fn cadence_throttle(seq: u32) -> f64 {
    0.575 + 0.425 * ((seq as f64) * 0.20).sin()
}

#[derive(Resource, Default)]
struct ReleaseProof {
    sent: bool,
    seq: Option<u32>,
    acknowledged: bool,
    stopped_x: Option<f64>,
    stable: bool,
    replay_ok: bool,
    replay_attempted: bool,
    batch_attempted: bool,
    batch_rejected: bool,
}

/// Client-side progress of the control cases that follow the named release.
#[derive(Resource, Default)]
struct ControlCases {
    /// Newest host position of G2 and the input sequence it acknowledges.
    g2_x: f64,
    g2_ack: u32,
    /// The stability window of the named release has ended; later cases move G2.
    stable_closed: bool,
    partial_sent: bool,
    partial_stopped: bool,
    replay_due: bool,
    /// A completed and a refused replay returned the clocks.
    replay: Option<bool>,
    /// A faulted replay returned the clocks without a solver step.
    fault_replay: Option<bool>,
    /// This peer held levels on G2 before the takeover.
    had_levels: bool,
    lost_at: Option<f32>,
    holds_retired: Option<bool>,
    /// Highest sequence of the first possession.
    earlier_seq: u32,
    reclaim_sent: bool,
    /// When the late packet left, and G2's position then.
    late_sent: Option<(f32, f64)>,
    late_refused: Option<bool>,
    /// When the second possession began to drive, and G2's position then.
    redrive: Option<(f32, f64)>,
    redrive_ticks: u32,
    /// When the stop of the second drive was written.
    redrive_stopped: Option<f32>,
    /// The stop is to be taken out of the outbox before its first send.
    drop_stop: bool,
    stop_dropped: u32,
    regained: Option<bool>,
}

impl ControlCases {
    fn passed(&self) -> bool {
        [
            self.replay,
            self.fault_replay,
            self.holds_retired,
            self.late_refused,
            self.regained,
        ] == [Some(true); 5]
    }
}

/// Solver steps the client's replay probes ran.
#[derive(Resource, Default)]
struct ReplaySolverSteps(u32);

/// Makes the replayed exchange raise [`REPLAY_EXCHANGE_FAULT`].
#[derive(Resource, Default)]
struct FaultTheExchange(bool);

/// Host-side progress of the deleted-endpoint and takeover cases.
#[derive(Resource, Default)]
struct HostCases {
    /// Tick and time of G3's deletion, and its inputs queued then.
    g3_deleted: Option<(u64, f32)>,
    g3_queued: usize,
    g3_retired: bool,
    g3_replacement: Option<Entity>,
    partial_seen_at: Option<f32>,
    /// 0 = waiting, 1 = took G2, 2 = freed G2, 3 = exclusive possession restored.
    takeover_stage: u8,
    /// The fixed timestep to return to while the host ticks slowly.
    slow: Option<std::time::Duration>,
    slow_done: bool,
    /// Most G2 actions waiting before and after the host consumed a slow tick.
    waiting_before: usize,
    waiting_after: usize,
}

/// G2's position computed from the capture's records alone, beside the live
/// integrator.
#[derive(Resource, Default)]
struct CaptureShadow {
    cursor: usize,
    level: f64,
    x: f64,
    /// Records whose tick is not the tick that consumed them.
    tick_mismatches: u32,
}

/// The host's verdict, taken shortly before it exits.
#[derive(Resource, Default)]
struct HostVerdict(Option<bool>);

/// Own an explicitly empty scene before runtime-generated fixture entities enter it.
fn initialize_empty_smoke_scene(world: &mut World) {
    use lunco_core::{
        SceneTransition, SceneTransitionAdmission, SceneTransitionCoordinator,
        SceneTransitionRequest,
    };
    let transition = SceneTransition::Clear;
    let id = {
        let mut coordinator = world.resource_mut::<SceneTransitionCoordinator>();
        assert_eq!(
            coordinator.admit(SceneTransitionRequest::Clear),
            SceneTransitionAdmission::Admitted
        );
        assert_eq!(
            coordinator.take_admitted(),
            Some(SceneTransitionRequest::Clear)
        );
        coordinator.start(transition.clone())
    };
    world.trigger(lunco_core::SceneTransitionStarted {
        id,
        transition: transition.clone(),
    });
    lunco_core::run_scene_teardown(world);
    assert!(
        world
            .resource_mut::<SceneTransitionCoordinator>()
            .complete(id)
    );
    world.trigger(lunco_core::SceneTransitionCompleted { id, transition });
    world.trigger(lunco_core::SceneTransitionCommitted { id });
}

fn setup_smoke_frame(mut commands: Commands, grids: Query<Entity, With<lunco_spatial::WorldGrid>>) {
    let grid = grids
        .single()
        .expect("smoke requires the production world shell");
    commands
        .entity(grid)
        .insert(lunco_celestial::ReferenceFrame::World);
    commands.insert_resource(lunco_spatial::ActivePhysicsFrame(grid));
}

fn install_zero_wiring(commands: &mut Commands, targets: &[Entity]) {
    let source = commands
        .spawn((
            lunco_core::GlobalEntityId::from_raw(0x00AB_C000),
            lunco_port_core::Port::with_contract(
                0.0,
                lunco_port_core::ScalarPortContract::default(),
            )
            .expect("smoke zero source has a valid contract"),
        ))
        .id();
    for &target in targets {
        commands.spawn((
            lunco_cosim_core::SimConnection {
                start_element: source,
                start_connector: "value".into(),
                start_is_input: false,
                end_element: target,
                end_connector: "throttle".into(),
                scale: 1.0,
                offset: 0.0,
            },
            ChildOf(target),
        ));
    }
}

fn record_release_receipt(
    trigger: On<lunco_core_session::PortControlCommitted>,
    mut proof: ResMut<ReleaseProof>,
) {
    let receipt = trigger.event();
    if matches!(&receipt.frame.action, lunco_core_session::PortControlAction::ReleasePort(name) if name == "throttle")
    {
        proof.seq = Some(receipt.frame.seq);
    }
}

/// Send malformed/unauthorized data through the real external wire boundary.
fn enqueue_control_probe(
    outbox: &mut lunco_networking_sync::sync::SyncOutbox,
    producer: SessionId,
    target: u64,
    seq: u32,
    writes: Vec<(&str, f64)>,
) {
    let mut mutation = lunco_command_contracts::Mutation::local(lunco_networking_sync::sync::SyncCommand {
        type_name: "SetPorts".into(),
        data: serde_json::json!({"target": target, "writes": writes, "seq": seq, "tick": 1, "producer_id": null}).to_string(),
    });
    mutation.origin = producer;
    outbox.0.push((
        lunco_command_contracts::SyncChannel::ControlStream,
        lunco_networking_sync::sync::SyncEnvelope::Command(mutation),
    ));
}

fn client_replay_probe(world: &mut World) {
    if !world.resource::<ReleaseProof>().sent || world.resource::<ReleaseProof>().replay_attempted {
        return;
    }
    let Some(rovers) = world.get_resource::<Rovers>().copied() else {
        return;
    };
    let frames = world
        .resource::<lunco_core_session::OwnedInputLog>()
        .0
        .get(&G2_GID)
        .map(|log| log.frames.iter().rev().take(2).cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    if frames.len() != 2
        || !matches!(
            &frames[0].action,
            lunco_core_session::PortControlAction::ReleasePort(_)
        )
    {
        return;
    }
    world.resource_mut::<ReleaseProof>().replay_attempted = true;
    let result = (|| {
        lunco_cosim::replay_control_frame(world, rovers.g2, &frames[1])?;
        lunco_cosim::systems::propagate::propagate_connections(world);
        let historical = frames[1]
            .control_levels
            .iter()
            .find(|(name, _)| name == "throttle")
            .map(|(_, value)| *value)
            .ok_or("historical frame is missing throttle")?;
        if world
            .get::<lunco_port_core::InputPorts>(rovers.g2)
            .ok_or("missing control surface")?
            .cmd("throttle")
            != historical
        {
            return Err("historical controller level was overwritten".to_owned());
        }
        lunco_cosim::replay_control_frame(world, rovers.g2, &frames[0])?;
        lunco_cosim::systems::propagate::propagate_connections(world);
        if world
            .resource::<lunco_cosim_core::PortHolds>()
            .get(rovers.g2, "throttle")
            .is_some()
            || world
                .get::<lunco_port_core::InputPorts>(rovers.g2)
                .ok_or("missing control surface")?
                .cmd("throttle")
                != 0.0
        {
            return Err("replayed release did not restore authored zero wiring".into());
        }
        Ok::<(), String>(())
    })();
    world.resource_mut::<ReleaseProof>().replay_ok = result.is_ok();
    if let Err(error) = result {
        error!("[test] replay contract failed: {error}");
    }
}

fn client_batch_rejection_probe(world: &mut World) {
    if !world.resource::<ReleaseProof>().acknowledged
        || world.resource::<ReleaseProof>().batch_attempted
    {
        return;
    }
    world.resource_mut::<ReleaseProof>().batch_attempted = true;
    let Some(rovers) = world.get_resource::<Rovers>().copied() else {
        return;
    };
    let targets = [rovers.g1, rovers.g2];
    let values = |world: &World| {
        targets
            .iter()
            .map(|target| {
                world
                    .get::<lunco_port_core::InputPorts>(*target)
                    .map(|ports| ports.cmd("throttle"))
            })
            .collect::<Option<Vec<_>>>()
    };
    let logs = |world: &World| {
        [G1_GID, G2_GID].map(|gid| {
            world
                .resource::<lunco_core_session::OwnedInputLog>()
                .0
                .get(&gid)
                .map(|log| (log.next_seq, log.frames.len()))
        })
    };
    let before_values = values(world);
    let before_logs = logs(world);
    let before_holds = world.resource::<lunco_cosim_core::PortHolds>().snapshot();
    let before_pending = world
        .resource::<lunco_core_session::PendingSessionInputs>()
        .len();
    let id = lunco_command_contracts::OpId::new().0;
    let previous = world.resource::<lunco_core::ActiveCommandId>().clone();
    let session = world.resource::<lunco_core_session::LocalSession>().0;
    world
        .resource_mut::<lunco_core::ActiveCommandId>()
        .set_with_origin(
            id,
            Some(lunco_core::CommandOrigin::LocalUser {
                session_id: session,
            }),
        );
    world.trigger(lunco_cosim_core::commands::SetPortsBatch {
        batches: targets
            .into_iter()
            .map(|target| lunco_cosim_core::commands::PortInputBatch {
                target,
                writes: vec![("throttle".into(), 0.75)],
            })
            .collect(),
        producer_id: None,
    });
    world.flush();
    *world.resource_mut::<lunco_core::ActiveCommandId>() = previous;
    let rejected = matches!(world.resource::<lunco_core::CommandResults>().get(id),
        Some(lunco_core::CommandOutcome::Rejected(lunco_command_contracts::Reject::InvalidOp(message)))
            if message.contains("ordered network controls are single-target"));
    let unchanged = before_values.is_some()
        && values(world) == before_values
        && logs(world) == before_logs
        && world.resource::<lunco_cosim_core::PortHolds>().snapshot() == before_holds
        && world
            .resource::<lunco_core_session::PendingSessionInputs>()
            .len()
            == before_pending;
    world.resource_mut::<ReleaseProof>().batch_rejected = rejected && unchanged;
    info!("[test] local shared batch terminal_rejected={rejected} unchanged={unchanged}");
}

/// Client-side running integral of the sweep it SENT — the distance the host
/// should reach if it applied every input (the cadence ground truth).
#[derive(Resource, Default)]
struct ClientIdealX(f32);

#[derive(Component)]
struct TestRover;

/// Which rover this entity stands in for (so reports/asserts can tell them
/// apart on both peers).
#[derive(Component, Clone, Copy)]
struct RoverGid(u64);

/// The local stand-in rover entities (host's authoritative ones / client proxies).
#[derive(Resource, Clone, Copy)]
struct Rovers {
    g1: Entity,
    g2: Entity,
    g3: Entity,
}

/// Client: furthest x each proxy reached (the PASS metric).
#[derive(Resource, Default)]
struct MaxProxyX {
    g1: f32,
    g2: f32,
}

/// Latches the handshake-assigned session id the first time it is non-zero, so the
/// end-of-run verdict survives the disconnect that resets `LocalSession` back to 0
/// when the host exits a moment before the client.
#[derive(Resource, Default)]
struct MySession(u64);

fn main() {
    let mode = match NetworkMode::from_args() {
        Ok(Some(mode)) => mode,
        Ok(None) => {
            eprintln!("usage: net_smoke --host [port] | --connect <addr>");
            std::process::exit(2);
        }
        Err(error) => {
            eprintln!("net_smoke: {error}");
            std::process::exit(2);
        }
    };
    let is_host = matches!(mode, NetworkMode::Host { .. });

    let mut app = App::new();
    // Throttle the HOST's Update loop below the fixed rate so `drain_sync_inbox`
    // (Update) subsamples the client's per-fixed-tick input stream — reproducing
    // the render-cadence input loss the buffer fixes. The client runs unthrottled.
    if is_host {
        app.add_plugins(
            MinimalPlugins.set(bevy::app::ScheduleRunnerPlugin::run_loop(
                std::time::Duration::from_secs_f64(1.0 / HOST_UPDATE_HZ),
            )),
        );
    } else {
        app.add_plugins(MinimalPlugins);
    }
    app.add_plugins(bevy::log::LogPlugin::default());
    // A domain plugin (core/api/networking) uses `init_state`, which needs the
    // `StateTransition` schedule — absent from `MinimalPlugins`. `DefaultPlugins`
    // would pull it in, but this harness is windowless; add just `StatesPlugin`.
    app.add_plugins(bevy::state::app::StatesPlugin);
    // The SyncPlugin's tutor-mode input-blocking systems (`block_bevy_inputs`,
    // `block_perspective_inputs`) take `ResMut<ButtonInput<…>>`; `MinimalPlugins`
    // omits those resources (no window), so seed empty ones here to keep the systems
    // from panicking on a missing resource. Cheaper than a full `InputPlugin`.
    app.init_resource::<ButtonInput<KeyCode>>();
    app.init_resource::<ButtonInput<MouseButton>>();
    // `apply_tutorial_mirroring` takes `ResMut<WorkspaceResource>` (non-optional);
    // the full app provides it via the workspace plugin, absent here — seed an empty.
    app.init_resource::<lunco_workspace::WorkspaceResource>();
    // Every producer of one tick shares this input order. The full app gets it
    // from the semantic-control plugin, which also needs the input devices.
    app.init_resource::<lunco_control_core::SimulationInputOrderAllocator>();
    app.init_resource::<MySession>();
    // This harness owns Application replication: it has no active Twin or USD
    // scene. The explicit wire scope must remain Application on both peers.
    // Journal plane: give both peers a `JournalResource` so the journal-sync
    // systems (`stamp_host_journal_author`, `broadcast_journal_entries`, the
    // inbound merge arm) are live. The host stamps author "host" at Startup; the
    // client stamps "peer-<session>" on handshake. Faithful to the full app's
    // `TwinJournalPlugin`; inserted directly to keep the harness minimal.
    app.insert_resource(JournalResource::new(
        TwinId::new("smoke"),
        AuthorId::local(),
    ));
    app.add_plugins(lunco_core_runtime::LunCoCoreRuntimePlugin);
    app.add_plugins(lunco_telemetry_core::LunCoTelemetryCorePlugin);
    app.add_plugins(lunco_core_session::LunCoCoreSessionPlugin);
    app.add_plugins(lunco_api_transport::LunCoApiPlugin::default());
    app.init_resource::<lunco_core::SceneTransitionCoordinator>();
    app.add_systems(
        Startup,
        initialize_empty_smoke_scene.before(lunco_spatial::world::WorldShellSet),
    );
    app.add_plugins(lunco_spatial::WorldShellPlugin);
    app.init_resource::<lunco_celestial_spatial_core::ReferenceFrameIndex>();
    app.add_systems(
        Startup,
        setup_smoke_frame.after(lunco_spatial::world::WorldShellSet),
    );
    app.add_systems(
        PreUpdate,
        lunco_celestial_spatial_core::update_reference_frame_index,
    );
    app.add_plugins(lunco_cosim::CoSimPlugin);
    app.add_plugins(LunCoNetworkingPlugin { mode: Some(mode) });
    app.init_resource::<ReleaseProof>();
    app.add_observer(record_release_receipt);

    // Register the command types so the wire reflect (de)serialize + trigger
    // path works (the domain plugins normally do this; the harness skips them).
    app.register_type::<lunco_cosim_core::commands::SetPorts>();
    app.register_type::<lunco_control_core::commands::AcquireControl>();
    app.register_type::<lunco_core_session::commands::ClaimControl>();

    // Both peers activate the SAME scripted (rhai) convergent merge policy before
    // any edits are authored — exercising conflict resolution over the real wire.
    app.add_systems(Startup, activate_smoke_merge_policy);

    if is_host {
        app.init_resource::<HostCases>();
        app.init_resource::<CaptureShadow>();
        app.init_resource::<HostVerdict>();
        app.add_systems(
            Startup,
            (host_spawn_rovers, host_start_capture).after(setup_smoke_frame),
        );
        app.add_observer(host_on_possess);
        // Integrate per FIXED tick (not render Update): the cadence divergence is a
        // fixed-vs-render-rate artifact, so the integrator must live on the fixed clock.
        app.add_systems(
            FixedUpdate,
            (
                (
                    host_delete_queued_endpoint,
                    host_waiting_before,
                    lunco_networking_core::prediction::apply_buffered_client_inputs,
                    host_slow_window,
                )
                    .chain()
                    .after(lunco_core_runtime::SimTickSet)
                    .after(lunco_core_session::SessionInputCommitSet)
                    .before(lunco_core_runtime::ControlDacSet),
                (host_apply_and_integrate, host_shadow_capture)
                    .chain()
                    .after(lunco_core_runtime::ControlDacSet),
            ),
        );
        app.add_systems(
            Update,
            (
                host_report,
                host_replace_g3,
                host_takeover,
                host_verdict,
                host_author_journal_entry,
                host_journal_report,
            ),
        );
    } else {
        app.init_resource::<MaxProxyX>();
        app.init_resource::<ClientIdealX>();
        app.init_resource::<ControlCases>();
        app.init_resource::<ReplaySolverSteps>();
        app.init_resource::<FaultTheExchange>();
        // The solver schedule the prediction replay steps. This harness has no
        // solver: a counter stands in for it.
        app.init_resource::<lunco_core_runtime::RollbackInProgress>();
        app.add_systems(
            avian3d::prelude::PhysicsSchedule,
            count_replayed_solver_step.ambiguous_with_all(),
        );
        app.add_systems(
            lunco_core_runtime::RollbackReplay,
            fault_the_exchange.ambiguous_with_all(),
        );
        app.add_systems(Startup, client_spawn_proxies.after(setup_smoke_frame));
        // After the fixed tick that wrote the stop, before the transport sends.
        app.add_systems(FixedPostUpdate, client_drop_final_write);
        // The cadence drive runs on the FIXED clock (one seq-stamped input per tick).
        app.add_systems(
            FixedUpdate,
            (client_drive_cadence, client_control_cases)
                .chain()
                .after(lunco_core_runtime::SimTickSet)
                .before(lunco_core_runtime::ControlDacSet),
        );
        app.add_systems(
            Update,
            (
                client_replay_probe,
                client_batch_rejection_probe,
                client_prediction_replay_probe,
            ),
        );
        app.add_systems(
            Update,
            (
                client_act,
                client_mark_possessed,
                test_apply_snapshots,
                client_report,
                client_author_journal_entry,
            ),
        );
    }

    app.add_systems(Update, (report_session, exit_after_timeout));
    app.run();
}

// ── Host (authoritative) ──────────────────────────────────────────────────────

fn spawn_host_rover(commands: &mut Commands, grid: Entity, name: &str, gid: u64) -> Entity {
    commands
        .spawn((
            Name::new(name.to_string()),
            Transform::default(),
            GlobalTransform::default(),
            lunco_core::GlobalEntityId::from_raw(gid),
            lunco_core_session::NetReplicate,
            TestRover,
            RoverGid(gid),
            lunco_port_core::InputPorts::new(&["throttle", "steer"]),
            avian3d::prelude::Position::default(),
            avian3d::prelude::Rotation::default(),
            big_space::prelude::CellCoord::default(),
            ChildOf(grid),
        ))
        .id()
}

fn host_spawn_rovers(mut commands: Commands, grid: Res<lunco_spatial::ActivePhysicsFrame>) {
    let g1 = spawn_host_rover(&mut commands, grid.0, "HostRover_G1", G1_GID);
    let g2 = spawn_host_rover(&mut commands, grid.0, "HostRover_G2", G2_GID);
    let g3 = spawn_host_rover(&mut commands, grid.0, "HostRover_G3", G3_GID);
    install_zero_wiring(&mut commands, &[g1, g2, g3]);
    commands.insert_resource(Rovers { g1, g2, g3 });

    // The host claims its own rover (G1) through the real possession observer.
    // `guard` is None here → the claim is attributed to the host's `LocalSession`
    // (`SessionId::LOCAL`). The client must NOT be able to take it.
    commands.trigger(lunco_control_core::commands::AcquireControl {
        source: Some(g1),
        target: g1,
        bind_camera: true,
    });
    info!("[test] host rovers spawned g1(self)={G1_GID:#x} g2(free)={G2_GID:#x}");
}

/// Mirror of `record_possession_authority`: claim ownership for the possessing
/// session (origin from the wire-apply guard, else the local host session) so
/// its drives are authorized (G4). Exclusivity is enforced by `claim`.
fn host_on_possess(
    trigger: On<lunco_control_core::commands::AcquireControl>,
    guard: Res<lunco_core_session::SyncApplyGuard>,
    local: Res<lunco_core_session::LocalSession>,
    q_gid: Query<&lunco_core::GlobalEntityId>,
    mut reg: ResMut<lunco_core_session::SessionRegistry>,
) {
    let cmd = trigger.event();
    let origin = guard.0.unwrap_or(local.0);
    match q_gid.get(cmd.target) {
        Ok(g) => match reg.claim(origin, g.get()) {
            Ok(()) => info!(
                "[test] possession CLAIMED gid={:#x} by session={origin}",
                g.get()
            ),
            Err(c) => warn!(
                "[test] possession DENIED gid={:#x} for {origin} (owned by {c})",
                g.get()
            ),
        },
        Err(_) => warn!("[test] possess target {:?} has no gid", cmd.target),
    }
}

/// Record every admitted input of the run.
fn host_start_capture(
    settings: Res<lunco_core_session::SessionInputStreamSettings>,
    mut stream: ResMut<lunco_core_session::SessionInputStream>,
) {
    stream
        .begin(settings.max_records_per_capture)
        .expect("the smoke capture starts");
}

/// Delete the replicated G3 rover while authenticated client input for it is
/// queued. The queue must go with it, and `broadcast_despawns` must emit a
/// `Despawn(G3_GID)` that removes the client's proxy (B5 despawn replication).
fn host_delete_queued_endpoint(world: &mut World) {
    let now = world.resource::<Time>().elapsed_secs();
    if world.resource::<HostCases>().g3_deleted.is_some() || now < G3_DESPAWN_AT {
        return;
    }
    let queued = world
        .resource::<lunco_core_session::BufferedClientInputs>()
        .waiting(G3_GID);
    let Some(rovers) = world.get_resource::<Rovers>().copied() else {
        return;
    };
    if queued == 0 {
        return;
    }
    world.despawn(rovers.g3);
    let retired = world
        .resource::<lunco_core_session::BufferedClientInputs>()
        .waiting(G3_GID)
        == 0;
    let tick = world.resource::<lunco_core_runtime::SimTick>().0;
    let mut cases = world.resource_mut::<HostCases>();
    cases.g3_deleted = Some((tick, now));
    cases.g3_queued = queued;
    cases.g3_retired = retired;
    info!(
        "[test] host deleted G3 ({G3_GID:#x}) with {queued} queued inputs; retired={retired} \
         — expect client proxy removal"
    );
}

/// A new endpoint takes the deleted rover's id. Nothing sent to the deleted
/// rover may reach it.
fn host_replace_g3(
    time: Res<Time>,
    grid: Res<lunco_spatial::ActivePhysicsFrame>,
    mut cases: ResMut<HostCases>,
    mut commands: Commands,
) {
    let Some((_, deleted_at)) = cases.g3_deleted else {
        return;
    };
    if cases.g3_replacement.is_some() || time.elapsed_secs() < deleted_at + 1.0 {
        return;
    }
    cases.g3_replacement = Some(spawn_host_rover(
        &mut commands,
        grid.0,
        "HostRover_G3_replacement",
        G3_GID,
    ));
    info!("[test] host spawned a replacement with G3's id");
}

/// Take G2 from the client through the generic claim, hold it, then free it by
/// claiming G1 again. No peer has an avatar link to either rover.
fn host_takeover(
    time: Res<Time>,
    rovers: Option<Res<Rovers>>,
    ports: Query<&lunco_port_core::InputPorts>,
    mut cases: ResMut<HostCases>,
    mut registry: ResMut<lunco_core_session::SessionRegistry>,
    mut commands: Commands,
) {
    let Some(rovers) = rovers else {
        return;
    };
    let now = time.elapsed_secs();
    let Some(seen) = cases.partial_seen_at else {
        if ports
            .get(rovers.g2)
            .is_ok_and(|ports| ports.cmd("steer") == PARTIAL_STEER)
        {
            cases.partial_seen_at = Some(now);
        }
        return;
    };
    match cases.takeover_stage {
        0 if now >= seen + TAKEOVER_AFTER => {
            registry.set_policy(lunco_core_session::PossessionPolicy::LastWins);
            commands.trigger(lunco_core_session::commands::ClaimControl { target: rovers.g2 });
            cases.takeover_stage = 1;
            info!("[test] host takes G2 from the client");
        }
        1 if now >= seen + TAKEOVER_AFTER + TAKEOVER_HELD => {
            commands.trigger(lunco_core_session::commands::ClaimControl { target: rovers.g1 });
            cases.takeover_stage = 2;
            info!("[test] host frees G2 and claims G1 again");
        }
        2 if now >= seen + TAKEOVER_AFTER + TAKEOVER_HELD + 0.25 => {
            registry.set_policy(lunco_core_session::PossessionPolicy::Exclusive);
            cases.takeover_stage = 3;
        }
        _ => {}
    }
}

/// The fixture's integrator reads the production port owner after propagation.
fn host_waiting_before(
    buffered: Res<lunco_core_session::BufferedClientInputs>,
    mut cases: ResMut<HostCases>,
) {
    if cases.slow.is_some() {
        cases.waiting_before = cases.waiting_before.max(buffered.waiting(G2_GID));
    }
}

/// While the client's second drive is held the host ticks at a third of the
/// client's rate, so the client's actions arrive faster than one per tick.
fn host_slow_window(
    rovers: Option<Res<Rovers>>,
    ports: Query<&lunco_port_core::InputPorts>,
    buffered: Res<lunco_core_session::BufferedClientInputs>,
    mut fixed: ResMut<Time<Fixed>>,
    mut cases: ResMut<HostCases>,
) {
    let Some(throttle) = rovers
        .and_then(|rovers| ports.get(rovers.g2).ok())
        .map(|ports| ports.cmd("throttle"))
    else {
        return;
    };
    if let Some(timestep) = cases.slow {
        cases.waiting_after = cases.waiting_after.max(buffered.waiting(G2_GID));
        if throttle == 0.0 {
            fixed.set_timestep(timestep);
            cases.slow = None;
            cases.slow_done = true;
            info!(
                "[test] host ticks at its own rate again; waiting before/after a slow tick: {}/{}",
                cases.waiting_before, cases.waiting_after
            );
        }
    } else if !cases.slow_done && throttle == REDRIVE_THROTTLE {
        cases.slow = Some(fixed.timestep());
        fixed.set_timestep_hz(SLOW_HOST_HZ);
        info!("[test] host ticks at {SLOW_HOST_HZ:.1} Hz");
    }
}

fn host_apply_and_integrate(
    time: Res<Time>,
    mut q: Query<
        (
            &lunco_port_core::InputPorts,
            &mut avian3d::prelude::Position,
            &mut Transform,
        ),
        With<TestRover>,
    >,
) {
    for (inputs, mut position, mut transform) in &mut q {
        position.0.x += inputs.cmd("throttle") * f64::from(FWD_SPEED) * time.delta_secs_f64();
        transform.translation = position.0.as_vec3();
    }
}

fn host_report(
    time: Res<Time>,
    mut timer: Local<f32>,
    q: Query<(&RoverGid, &Transform, &lunco_port_core::InputPorts), With<TestRover>>,
) {
    *timer += time.delta_secs();
    if *timer <= 1.0 {
        return;
    }
    *timer = 0.0;
    for (gid, transform, inputs) in &q {
        info!(
            "[test] host rover {:#x} x={:.2} drive={:.2}",
            gid.0,
            transform.translation.x,
            inputs.cmd("throttle")
        );
    }
}

/// Follow the capture: consume the records the capture gained this tick and
/// integrate G2 from them alone, as the live integrator does from the ports.
fn host_shadow_capture(
    time: Res<Time>,
    tick: Res<lunco_core_runtime::SimTick>,
    stream: Res<lunco_core_session::SessionInputStream>,
    mut shadow: ResMut<CaptureShadow>,
) {
    use lunco_core_session::SessionInputPayload;
    let records = stream.records();
    while let Some(record) = records.get(shadow.cursor) {
        shadow.cursor += 1;
        if record.target.get() != G2_GID {
            continue;
        }
        if record.effective_tick != tick.0 {
            shadow.tick_mismatches += 1;
        }
        match &record.payload {
            SessionInputPayload::PortInputWrites { writes, .. } => {
                for (name, value) in writes {
                    if name == "throttle" {
                        shadow.level = *value;
                    }
                }
            }
            // A released throttle returns to the fixture's authored zero wiring.
            SessionInputPayload::PortInputRelease { name, .. } if name == "throttle" => {
                shadow.level = 0.0;
            }
            SessionInputPayload::ControlInputRelease { .. }
            | SessionInputPayload::ControlInputsReleased => shadow.level = 0.0,
            _ => {}
        }
    }
    shadow.x += shadow.level * f64::from(FWD_SPEED) * time.delta_secs_f64();
}

/// Judge the capture and the host-side cases once every case has run.
fn host_verdict(world: &mut World) {
    use lunco_core_session::{SessionInputPayload, SessionInputProducer};
    if world.resource::<HostVerdict>().0.is_some()
        || world.resource::<Time>().elapsed_secs() < RUN_SECS - 1.0
    {
        return;
    }
    let Some(rovers) = world.get_resource::<Rovers>().copied() else {
        return;
    };
    let stream = world.resource::<lunco_core_session::SessionInputStream>();
    let records = stream.records();
    let remote = |gid: u64| {
        records.iter().filter(move |record| {
            record.target.get() == gid
                && matches!(record.producer, SessionInputProducer::Network { .. })
        })
    };
    let recording = stream.is_recording() && stream.failure().is_none();
    let remote_writes = remote(G2_GID)
        .filter(|record| matches!(record.payload, SessionInputPayload::PortInputWrites { .. }))
        .count();
    let named_release = remote(G2_GID).any(|record| {
        matches!(&record.payload,
            SessionInputPayload::PortInputRelease { name, .. } if name == "throttle")
    });
    let takeover_release = records.iter().any(|record| {
        record.target.get() == G2_GID
            && record.payload == SessionInputPayload::ControlInputsReleased
    });
    // Refused: every drive on the host's G1, the write naming an unknown input,
    // and the packet of the first possession.
    let refused_recorded = remote(G1_GID).count()
        + remote(G2_GID)
            .filter(|record| {
                matches!(&record.payload,
                SessionInputPayload::PortInputWrites { writes, .. }
                    if writes.iter().any(|(name, value)| {
                        name == "unknown_input" || *value == LATE_PACKET_THROTTLE
                    }))
            })
            .count();
    let tick_of = |port: &str, value: f64| {
        remote(G2_GID)
            .find(|record| {
                matches!(&record.payload,
                    SessionInputPayload::PortInputWrites { writes, .. }
                        if writes.len() == 1 && writes[0].0 == port && writes[0].1 == value)
            })
            .map(|record| record.effective_tick)
    };
    let partial_ticks = (
        tick_of("throttle", PARTIAL_THROTTLE),
        tick_of("steer", PARTIAL_STEER),
    );
    let partial_one_tick = partial_ticks.0.is_some() && partial_ticks.0 == partial_ticks.1;
    let cases = world.resource::<HostCases>();
    let throttle_writes = || {
        remote(G2_GID).filter_map(|record| match &record.payload {
            SessionInputPayload::PortInputWrites { writes, .. }
                if writes.len() == 1 && writes[0].0 == "throttle" =>
            {
                Some(writes[0].1)
            }
            _ => None,
        })
    };
    // Slow host: every action of the second drive committed, the stop last, and
    // the waiting input back at its bound after every slow tick.
    let redrive_writes = throttle_writes()
        .filter(|value| *value == REDRIVE_THROTTLE)
        .count();
    let stop_arrived = throttle_writes().last() == Some(0.0);
    let bound = lunco_core_session::BufferedClientInputs::MAX_WAITING_PER_TARGET;
    let slow_host = cases.slow_done
        && cases.waiting_before > bound
        && cases.waiting_after <= bound
        && redrive_writes == REDRIVE_TICKS as usize
        && stop_arrived;
    // G2 kept being driven while G3 and its queued input were removed.
    let g2_through_delete = cases.g3_deleted.map(|(deleted_tick, _)| {
        remote(G2_GID)
            .filter(|record| {
                (deleted_tick + 1..=deleted_tick + 64).contains(&record.effective_tick)
            })
            .count()
    });
    let g3_writes = remote(G3_GID).count();
    let g3_after_delete = cases.g3_deleted.map(|(deleted_tick, _)| {
        remote(G3_GID)
            .filter(|record| record.effective_tick >= deleted_tick)
            .count()
    });
    let replacement_untouched = cases.g3_replacement.is_some_and(|replacement| {
        world
            .get::<lunco_port_core::InputPorts>(replacement)
            .is_some_and(|ports| ports.cmd("throttle") == 0.0)
            && world
                .get::<avian3d::prelude::Position>(replacement)
                .is_some_and(|position| position.0.x == 0.0)
    });
    let shadow = world.resource::<CaptureShadow>();
    let g2_x = world
        .get::<avian3d::prelude::Position>(rovers.g2)
        .map_or(f64::NAN, |position| position.0.x);
    let reproduced = g2_x > 1.0 && (shadow.x - g2_x).abs() <= 1e-9 && shadow.tick_mismatches == 0;
    info!(
        "[test] CAPTURE recording={recording} records={} remote_writes={remote_writes} \
         named_release={named_release} takeover_release={takeover_release} \
         refused_recorded={refused_recorded} partial_ticks={partial_ticks:?} \
         g2_x={g2_x:.9} from_capture={:.9} tick_mismatches={}",
        records.len(),
        shadow.x,
        shadow.tick_mismatches
    );
    info!(
        "[test] ENDPOINTS g3_queued={} g3_retired={} g3_writes={g3_writes} \
         g3_after_delete={g3_after_delete:?} g2_through_delete={g2_through_delete:?} \
         replacement_untouched={replacement_untouched} takeover_stage={}",
        cases.g3_queued, cases.g3_retired, cases.takeover_stage
    );
    info!(
        "[test] SLOW-HOST done={} waiting_before={} waiting_after={} bound={bound} \
         redrive_writes={redrive_writes}/{REDRIVE_TICKS} stop_arrived={stop_arrived}",
        cases.slow_done, cases.waiting_before, cases.waiting_after
    );
    let passed = recording
        && remote_writes > 0
        && named_release
        && takeover_release
        && refused_recorded == 0
        && partial_one_tick
        && reproduced
        && cases.g3_queued > 0
        && cases.g3_retired
        && g3_writes > 0
        && g3_after_delete == Some(0)
        && g2_through_delete.is_some_and(|count| count >= DRIVEN_THROUGH_DELETE)
        && replacement_untouched
        && cases.takeover_stage == 3
        && slow_host;
    world.resource_mut::<HostVerdict>().0 = Some(passed);
}

// ── Client (proxy) ────────────────────────────────────────────────────────────

fn client_spawn_proxies(mut commands: Commands, grid: Res<lunco_spatial::ActivePhysicsFrame>) {
    let spawn = |commands: &mut Commands, name: &str, gid: u64| {
        commands
            .spawn((
                Name::new(name.to_string()),
                Transform::default(),
                GlobalTransform::default(),
                lunco_core::GlobalEntityId::from_raw(gid),
                TestRover,
                RoverGid(gid),
                // A replicated body: its newest control action is resent until
                // a snapshot acknowledges it.
                lunco_core_session::NetReplicate,
                lunco_port_core::InputPorts::new(&["throttle", "steer"]),
                avian3d::prelude::Position::default(),
                avian3d::prelude::Rotation::default(),
                big_space::prelude::CellCoord::default(),
                ChildOf(grid.0),
            ))
            .id()
    };
    let g1 = spawn(&mut commands, "ClientProxy_G1", G1_GID);
    let g2 = spawn(&mut commands, "ClientProxy_G2", G2_GID);
    let g3 = spawn(&mut commands, "ClientProxy_G3", G3_GID);
    install_zero_wiring(&mut commands, &[g1, g2, g3]);
    commands.insert_resource(Rovers { g1, g2, g3 });
    info!("[test] client proxies spawned g1={G1_GID:#x} g2={G2_GID:#x} g3={G3_GID:#x}");
}

/// After the handshake lands (LocalSession non-zero): possess G2 (free → should
/// be granted) and *also* try to possess G1 (host-owned → should be denied),
/// then drive **both** every frame. G2's drives are authorized and move it;
/// G1's are rejected by the host (the client never owns it).
fn client_act(
    local: Res<lunco_core_session::LocalSession>,
    rovers: Option<Res<Rovers>>,
    mut commands: Commands,
    mut acted: Local<bool>,
    mut outbox: ResMut<lunco_networking_sync::sync::SyncOutbox>,
) {
    if local.0.0 == 0 {
        return; // handshake not yet received
    }
    let Some(rovers) = rovers else {
        return;
    };
    if !*acted {
        // Claim the free rover…
        commands.trigger(lunco_control_core::commands::AcquireControl {
            source: Some(rovers.g2),
            target: rovers.g2,
            bind_camera: true,
        });
        // …and the rover the host will delete…
        commands.trigger(lunco_control_core::commands::AcquireControl {
            source: Some(rovers.g3),
            target: rovers.g3,
            bind_camera: true,
        });
        // …and attempt to steal the host's rover (must be refused).
        commands.trigger(lunco_control_core::commands::AcquireControl {
            source: Some(rovers.g1),
            target: rovers.g1,
            bind_camera: true,
        });
        *acted = true;
        // Reach the real host gate independently of local ownership rejection.
        enqueue_control_probe(&mut outbox, local.0, G1_GID, 1, vec![("throttle", 1.0)]);
        let mut mutation =
            lunco_command_contracts::Mutation::local(lunco_networking_sync::sync::SyncCommand {
                type_name: "SetPortsBatch".into(),
                data: serde_json::json!({"batches":[
                {"target":G1_GID,"writes":[["throttle",1.0]]},
                {"target":G2_GID,"writes":[["throttle",1.0]]}
            ],"producer_id":null})
                .to_string(),
            });
        mutation.origin = local.0;
        outbox.0.push((
            lunco_command_contracts::SyncChannel::CommandBus,
            lunco_networking_sync::sync::SyncEnvelope::Command(mutation),
        ));
        info!("[test] client requested possession of G2 (free) and G1 (host-owned)");
    }
}

/// Client cadence drive (FIXED clock): once possessed, send ONE seq-stamped
/// `SetPorts` per fixed tick for G2 with a CHANGING throttle sweep, and accumulate
/// the ideal x (integral of the sweep) — the distance the host reaches iff it
/// applies every input. Explicit named release then restores the fixture's
/// authored zero wire, which must remain zero after delayed and invalid packets.
fn client_drive_cadence(
    time: Res<Time>,
    local: Res<lunco_core_session::LocalSession>,
    ownership: Res<lunco_core_session::SessionRegistry>,
    rovers: Option<Res<Rovers>>,
    mut seq: Local<u32>,
    mut ideal: ResMut<ClientIdealX>,
    mut release: ResMut<ReleaseProof>,
    mut commands: Commands,
) {
    if local.0.0 == 0 || !ownership.owns(local.0, G2_GID) {
        return;
    }
    let Some(rovers) = rovers else {
        return;
    };
    if time.elapsed_secs() >= 8.0 {
        if !release.sent {
            release.sent = true;
            commands.trigger(lunco_cosim_core::commands::ReleasePort {
                target: rovers.g2,
                name: "throttle".into(),
                seq: 0,
                tick: 0,
                producer_id: None,
            });
        }
        return;
    }
    *seq += 1;
    let throttle = cadence_throttle(*seq);
    commands.trigger(lunco_cosim_core::commands::SetPorts {
        target: rovers.g2,
        writes: vec![("throttle".into(), throttle)],
        seq: 0,
        tick: 0,
        producer_id: None,
    });
    ideal.0 += throttle as f32 * FWD_SPEED * time.delta_secs();
}

/// A replicated body this client possesses is one it simulates itself. The full
/// app's prediction classifier keeps this marker; the harness has no solver, so
/// it follows the ownership table directly.
fn client_mark_possessed(
    local: Res<lunco_core_session::LocalSession>,
    ownership: Res<lunco_core_session::SessionRegistry>,
    proxies: Query<(Entity, &RoverGid, Has<lunco_core_session::OwnedLocally>), With<TestRover>>,
    mut commands: Commands,
) {
    for (proxy, gid, marked) in &proxies {
        let possessed = local.0.0 != 0 && ownership.owns(local.0, gid.0);
        if possessed && !marked {
            commands
                .entity(proxy)
                .insert(lunco_core_session::OwnedLocally);
        } else if !possessed && marked {
            commands
                .entity(proxy)
                .remove::<lunco_core_session::OwnedLocally>();
        }
    }
}

/// The control cases that follow the named release, on the FIXED clock so that
/// writes triggered in one run share one producer tick.
#[allow(clippy::too_many_arguments)]
fn client_control_cases(
    time: Res<Time>,
    local: Res<lunco_core_session::LocalSession>,
    ownership: Res<lunco_core_session::SessionRegistry>,
    rovers: Option<Res<Rovers>>,
    proxies: Query<(), With<TestRover>>,
    log: Res<lunco_core_session::OwnedInputLog>,
    mut holds: ResMut<lunco_cosim_core::PortHolds>,
    mut outbox: ResMut<lunco_networking_sync::sync::SyncOutbox>,
    mut cases: ResMut<ControlCases>,
    mut commands: Commands,
) {
    if local.0.0 == 0 {
        return;
    }
    let Some(rovers) = rovers else {
        return;
    };
    let now = time.elapsed_secs();
    let write = |commands: &mut Commands, target: Entity, port: &str, value: f64| {
        commands.trigger(lunco_cosim_core::commands::SetPorts {
            target,
            writes: vec![(port.into(), value)],
            seq: 0,
            tick: 0,
            producer_id: None,
        });
    };
    // G3: hold a level every tick until the host deletes the rover.
    if ownership.owns(local.0, G3_GID) && proxies.contains(rovers.g3) {
        write(&mut commands, rovers.g3, "throttle", G3_THROTTLE);
    }
    let owner = ownership.owner_of(G2_GID);
    let mine = owner == Some(local.0);
    let minted = log.0.get(&G2_GID).map_or(0, |log| log.next_seq);

    // Two partial writes of one tick, then a stop.
    if mine && !cases.partial_sent && now >= PARTIAL_WRITES_AT {
        cases.partial_sent = true;
        cases.stable_closed = true;
        write(&mut commands, rovers.g2, "throttle", PARTIAL_THROTTLE);
        write(&mut commands, rovers.g2, "steer", PARTIAL_STEER);
        return;
    }
    if mine && cases.partial_sent && !cases.partial_stopped && now >= PARTIAL_STOP_AT {
        cases.partial_stopped = true;
        write(&mut commands, rovers.g2, "throttle", 0.0);
        return;
    }
    if cases.partial_stopped && now >= REPLAY_PROBE_AT {
        cases.replay_due = true;
    }

    // Takeover. Before it this peer holds levels on G2 and an unrelated one on
    // G1; after it only the unrelated one is left.
    if mine && cases.replay.is_some() && !cases.had_levels {
        holds.hold(rovers.g1, "steer", UNRELATED_HOLD);
        cases.had_levels = !holds.control_levels(rovers.g2).is_empty();
        cases.earlier_seq = minted;
    }
    if cases.had_levels && cases.lost_at.is_none() && owner.is_some_and(|owner| owner != local.0) {
        cases.lost_at = Some(now);
    }
    if let Some(lost_at) = cases.lost_at
        && cases.holds_retired.is_none()
        && now >= lost_at + 0.5
    {
        cases.holds_retired = Some(
            holds.control_levels(rovers.g2).is_empty()
                && holds.get(rovers.g1, "steer") == Some(UNRELATED_HOLD),
        );
    }

    // Second possession: reclaim the freed rover, deliver a packet of the first
    // possession, then drive.
    if cases.holds_retired.is_some() && owner.is_none() && !cases.reclaim_sent {
        cases.reclaim_sent = true;
        commands.trigger(lunco_core_session::commands::ClaimControl { target: rovers.g2 });
        return;
    }
    if !(cases.reclaim_sent && mine) {
        return;
    }
    let Some((late_at, late_x)) = cases.late_sent else {
        enqueue_control_probe(
            &mut outbox,
            local.0,
            G2_GID,
            cases.earlier_seq,
            vec![("throttle", LATE_PACKET_THROTTLE)],
        );
        cases.late_sent = Some((now, cases.g2_x));
        return;
    };
    let Some((_, redrive_x)) = cases.redrive else {
        if now >= late_at + 1.0 {
            // Without its fence the host would apply the packet: its sequence
            // is ahead of the second possession's empty stream.
            cases.late_refused = Some((cases.g2_x - late_x).abs() < 1e-9);
            cases.redrive = Some((now, cases.g2_x));
        }
        return;
    };
    // The second drive: one write a tick while the host ticks slowly, then a
    // stop whose first send is dropped.
    if cases.redrive_ticks < REDRIVE_TICKS {
        cases.redrive_ticks += 1;
        write(&mut commands, rovers.g2, "throttle", REDRIVE_THROTTLE);
        return;
    }
    let Some(stopped_at) = cases.redrive_stopped else {
        cases.redrive_stopped = Some(now);
        cases.drop_stop = true;
        write(&mut commands, rovers.g2, "throttle", 0.0);
        return;
    };
    if cases.regained.is_none() && now >= stopped_at + 1.5 {
        info!(
            "[test] REDRIVE minted={minted} acknowledged={} moved={:.3} stop_dropped={}",
            cases.g2_ack,
            cases.g2_x - redrive_x,
            cases.stop_dropped
        );
        cases.regained = Some(
            minted > cases.earlier_seq
                && cases.g2_ack >= minted
                && cases.g2_x - redrive_x > 0.5
                && cases.stop_dropped == 1,
        );
    }
}

/// Take the stop of the second drive out of the outbox before the transport
/// sends it, once. The client must send it again until the host acknowledges it.
fn client_drop_final_write(
    mut cases: ResMut<ControlCases>,
    mut outbox: ResMut<lunco_networking_sync::sync::SyncOutbox>,
) {
    if !cases.drop_stop {
        return;
    }
    let is_g2_stop = |envelope: &lunco_networking_sync::sync::SyncEnvelope| {
        let lunco_networking_sync::sync::SyncEnvelope::Command(mutation) = envelope else {
            return false;
        };
        mutation.payload.type_name == "SetPorts"
            && serde_json::from_str::<serde_json::Value>(&mutation.payload.data).is_ok_and(|data| {
                data["target"] == G2_GID && data["writes"] == serde_json::json!([["throttle", 0.0]])
            })
    };
    let before = outbox.0.len();
    outbox.0.retain(|(_, envelope)| !is_g2_stop(envelope));
    let dropped = before - outbox.0.len();
    if dropped > 0 {
        cases.stop_dropped += dropped as u32;
        cases.drop_stop = false;
        info!("[test] dropped the stop of the second drive before its first send");
    }
}

/// Give the world the solver clocks for the length of one replay probe. Their
/// presence is how co-simulation recognises a solver, and this harness has none,
/// so they exist only while the probe runs. They have run before the replay
/// borrows them.
fn with_solver_clocks(world: &mut World, probe: impl FnOnce(&mut World)) {
    let mut physics = Time::<avian3d::prelude::Physics>::default();
    physics.advance_by(std::time::Duration::from_secs(3));
    let mut substeps = Time::<avian3d::prelude::Substeps>::default();
    substeps.advance_by(std::time::Duration::from_millis(750));
    world.insert_resource(physics);
    world.insert_resource(substeps);
    world.insert_resource(avian3d::prelude::SubstepCount(4));
    probe(world);
    world.remove_resource::<Time<avian3d::prelude::Physics>>();
    world.remove_resource::<Time<avian3d::prelude::Substeps>>();
    world.remove_resource::<avian3d::prelude::SubstepCount>();
}

fn count_replayed_solver_step(mut steps: ResMut<ReplaySolverSteps>) {
    steps.0 += 1;
}

fn fault_the_exchange(
    faulting: Res<FaultTheExchange>,
    mut faults: ResMut<lunco_core::RuntimeFaults>,
) {
    if faulting.0 {
        faults.raise(
            REPLAY_EXCHANGE_FAULT,
            None,
            "smoke exchange",
            "the replayed exchange failed on request",
        );
    }
}

/// Replay this client's recorded frames through the prediction replay: once to
/// the end, once into a frame the endpoint refuses, and last into an exchange
/// that faults. Each exit must return the live clocks, and no solver step may
/// follow the fault.
fn client_prediction_replay_probe(world: &mut World) {
    use lunco_networking_core::prediction::{ReplayedTicks, replay_input_frames, rollback_enabled};
    let (replay_due, replay, regained, fault_replay) = {
        let cases = world.resource::<ControlCases>();
        (
            cases.replay_due,
            cases.replay,
            cases.regained,
            cases.fault_replay,
        )
    };
    let Some(rovers) = world.get_resource::<Rovers>().copied() else {
        return;
    };
    let observe = |world: &World| {
        (
            world
                .resource::<Time<avian3d::prelude::Physics>>()
                .elapsed(),
            world
                .resource::<Time<avian3d::prelude::Substeps>>()
                .elapsed(),
            world.resource::<Time>().elapsed(),
            world.resource::<lunco_core_runtime::RollbackInProgress>().0,
        )
    };
    let steps = |world: &World| world.resource::<ReplaySolverSteps>().0;
    let newest = |world: &World, count: usize| {
        let frames = world
            .resource::<lunco_core_session::OwnedInputLog>()
            .0
            .get(&G2_GID)
            .map(|log| {
                log.frames
                    .iter()
                    .rev()
                    .take(count)
                    .cloned()
                    .collect::<Vec<_>>()
            })
            .unwrap_or_default();
        frames.into_iter().rev().collect::<Vec<_>>()
    };

    if replay_due && replay.is_none() {
        with_solver_clocks(world, |world| {
            // The two partial writes of one tick, then the stop.
            let frames = newest(world, 3);
            let grouped = frames.len() == 3
                && frames[0].tick != 0
                && frames[0].tick == frames[1].tick
                && frames[1].tick != frames[2].tick;
            let (clocks, solved) = (observe(world), steps(world));
            let completed = if grouped {
                replay_input_frames(world, rovers.g2, &frames)
            } else {
                Err("the newest frames are not two writes of one tick and a stop".to_owned())
            };
            let levels = world
                .get::<lunco_port_core::InputPorts>(rovers.g2)
                .map(|ports| (ports.cmd("steer"), ports.cmd("throttle")));
            let completed_ok = completed
                == Ok(ReplayedTicks {
                    replayed: 2,
                    recorded: 2,
                })
                && steps(world) == solved + 2
                && observe(world) == clocks
                && levels == Some((PARTIAL_STEER, 0.0));
            let (refused, refused_ok, restored) = if grouped {
                let mut foreign = frames[2].clone();
                foreign.input_values.push(("winch".to_owned(), 1.0));
                let refused = replay_input_frames(
                    world,
                    rovers.g2,
                    &[frames[0].clone(), frames[1].clone(), foreign],
                );
                let refused_ok =
                    refused.is_err() && steps(world) == solved + 3 && observe(world) == clocks;
                // Leave the endpoint as the live stream has it.
                let restored =
                    lunco_cosim::replay_control_frame(world, rovers.g2, &frames[2]).is_ok();
                (refused, refused_ok, restored)
            } else {
                (Err("not run".to_owned()), false, false)
            };
            info!(
                "[test] REPLAY rollback_enabled={} completed={completed:?} ok={completed_ok} \
             refused={refused:?} ok={refused_ok} restored={restored}",
                rollback_enabled()
            );
            world.resource_mut::<ControlCases>().replay =
                Some(rollback_enabled() && completed_ok && refused_ok && restored);
        });
    }

    // Last of all cases: the fault it raises stays for the rest of the run.
    if regained.is_some() && fault_replay.is_none() {
        with_solver_clocks(world, |world| {
            let frames = newest(world, 1);
            let (clocks, solved) = (observe(world), steps(world));
            world.resource_mut::<FaultTheExchange>().0 = true;
            let faulted = replay_input_frames(world, rovers.g2, &frames);
            world.resource_mut::<FaultTheExchange>().0 = false;
            let ok = !frames.is_empty()
                && faulted
                    .as_ref()
                    .is_err_and(|detail| detail.contains(REPLAY_EXCHANGE_FAULT))
                && steps(world) == solved
                && observe(world) == clocks;
            info!("[test] REPLAY faulted={faulted:?} ok={ok}");
            world.resource_mut::<ControlCases>().fault_replay = Some(rollback_enabled() && ok);
        });
    }
}

/// Client-side snapshot apply for this stand-in rover. The production path is
/// `lunco_networking_core::prediction::apply_incoming_snapshots`.
fn test_apply_snapshots(
    registry: Res<lunco_api::registry::ApiEntityRegistry>,
    mut snaps: ResMut<lunco_networking_core::session::IncomingSnapshots>,
    mut q: Query<(&mut Transform, &mut avian3d::prelude::Position)>,
    mut proof: ResMut<ReleaseProof>,
    mut cases: ResMut<ControlCases>,
    mut outbox: ResMut<lunco_networking_sync::sync::SyncOutbox>,
    local: Res<lunco_core_session::LocalSession>,
) {
    if snaps.0.is_empty() {
        return;
    }
    for s in snaps.0.drain(..) {
        if let Some(e) = registry.resolve(&lunco_core::GlobalEntityId::from_raw(s.gid)) {
            if let Ok((mut tf, mut position)) = q.get_mut(e) {
                position.0 = bevy::math::DVec3::from_array(s.pos);
                tf.translation = Vec3::from(s.t);
                tf.rotation = Quat::from_array(s.r);
                if s.gid == G2_GID {
                    cases.g2_x = s.pos[0];
                    cases.g2_ack = s.last_input_seq;
                }
                if s.gid == G2_GID
                    && !cases.stable_closed
                    && proof.seq.is_some_and(|seq| s.last_input_seq >= seq)
                {
                    if let Some(previous) = proof.stopped_x {
                        proof.stable &= (s.pos[0] - previous).abs() < 1e-6;
                    } else {
                        proof.stopped_x = Some(s.pos[0]);
                        proof.stable = true;
                        let seq = proof.seq.unwrap();
                        enqueue_control_probe(
                            &mut outbox,
                            local.0,
                            G2_GID,
                            seq.saturating_sub(1),
                            vec![("throttle", 1.0)],
                        );
                        enqueue_control_probe(
                            &mut outbox,
                            local.0,
                            G2_GID,
                            seq + 1,
                            vec![("throttle", 1.0), ("unknown_input", 1.0)],
                        );
                    }
                    proof.acknowledged = true;
                }
            }
        }
    }
}

fn client_report(
    time: Res<Time>,
    mut t: Local<f32>,
    rovers: Option<Res<Rovers>>,
    q: Query<(&RoverGid, &Transform), With<TestRover>>,
    mut maxx: ResMut<MaxProxyX>,
    ideal: Res<ClientIdealX>,
) {
    if rovers.is_none() {
        return;
    }
    let mut g2_now = 0.0;
    for (gid, tf) in q.iter() {
        let x = tf.translation.x;
        match gid.0 {
            G1_GID => maxx.g1 = maxx.g1.max(x),
            G2_GID => {
                maxx.g2 = maxx.g2.max(x);
                g2_now = x;
            }
            _ => {}
        }
    }
    *t += time.delta_secs();
    if *t > 1.0 {
        *t = 0.0;
        // CADENCE metric: host's actual G2 x (via snapshot) vs the client's ideal
        // integral of the sweep it sent. ratio → 1.0 means the host applied every
        // input; ratio < 1 is dropped-input cadence loss.
        let ratio = if ideal.0 > 0.01 {
            g2_now / ideal.0
        } else {
            1.0
        };
        info!(
            "[test] CADENCE g2_actual={:.2} ideal={:.2} ratio={:.3} (g1={:.2})",
            g2_now, ideal.0, ratio, maxx.g1
        );
    }
}

// ── Journal plane (host ↔ client edit-history sync over the real wire) ─────────

/// The scripted convergent merge policy both peers activate. Orders concurrent
/// entries by author **descending** — the reverse of the built-in `(lamport,
/// author)` key — so its effect is visible in the merged order.
const SMOKE_MERGE_HOOK: &str = "smoke.merge.author_desc";
const SMOKE_MERGE_SRC: &str =
    "fn cmp(a, b) { if a.author < b.author { 1 } else if a.author > b.author { -1 } else { 0 } }";

/// Both peers, at startup: activate the SAME scripted merge policy, so the whole
/// journal plane (client scene replay, `append_remote` main re-pointing,
/// `merged_head`) resolves concurrent edits via the rhai hook rather than the
/// built-in key. Identical hook id + source on every peer ⇒ convergent (the
/// [`MergeStrategy`] determinism contract). This is the "conflict resolution
/// strategies but in rhai" path exercised over the real WebTransport wire.
fn activate_smoke_merge_policy(
    journal: Option<Res<JournalResource>>,
    hooks: Res<lunco_hooks::HookRegistry>,
) {
    let Some(j) = journal else {
        return;
    };
    match lunco_scripting_rhai_world::policy::activate_scripted_merge_policy(
        &hooks,
        &j,
        SMOKE_MERGE_HOOK,
        "cmp",
        SMOKE_MERGE_SRC,
    ) {
        Ok(()) => {
            info!("[test] activated scripted merge policy '{SMOKE_MERGE_HOOK}' (author-descending)")
        }
        Err(e) => warn!("[test] scripted merge policy failed to compile: {e}"),
    }
}

/// Author one journal `Op` entry (a stand-in USD edit) into `journal`, tagged as
/// `marker`. `EntryId.author` is the journal's stamped local author (host="host",
/// client="peer-<session>").
fn author_marker(journal: &JournalResource, marker: &str) {
    journal.with_write(|j| {
        j.append_local(
            AuthorTag::for_tool("test"),
            DocumentId::new(1),
            EntryKind::Op {
                domain: DomainKind::Usd,
                op: serde_json::json!({ "marker": marker }),
                inverse: serde_json::json!({}),
            },
            None,
        );
    });
}

/// Host: author one journal edit mid-run. `broadcast_journal_entries` ships it to
/// the client over the real wire; the client's `append_remote` merges it — the
/// host→client journal-sync exercise.
fn host_author_journal_entry(
    time: Res<Time>,
    journal: Option<Res<JournalResource>>,
    mut done: Local<bool>,
) {
    if *done || time.elapsed_secs() < HOST_JOURNAL_AT {
        return;
    }
    if let Some(j) = journal {
        author_marker(&j, "H1");
        *done = true;
        info!("[test] host authored journal entry H1 (expect client to receive it)");
    }
}

/// Host: report how many journal entries authored by a PEER (client) it holds —
/// non-zero proves the client→host journal upload landed (the bidirectional leg).
fn host_journal_report(time: Res<Time>, mut t: Local<f32>, journal: Option<Res<JournalResource>>) {
    *t += time.delta_secs();
    if *t < 1.0 {
        return;
    }
    *t = 0.0;
    if let Some(j) = journal {
        let (total, peers) = j.with_read(|jj| {
            let me = jj.local_author();
            (
                jj.len(),
                jj.entries().filter(|e| &e.id.author != me).count(),
            )
        });
        info!("[test] HOST-JOURNAL total={total} peer_entries={peers}");
    }
}

/// Client: after the handshake, author one journal edit — the journal plane ships
/// it UP to the host (client→host), the bidirectional leg.
fn client_author_journal_entry(
    time: Res<Time>,
    local: Res<lunco_core_session::LocalSession>,
    journal: Option<Res<JournalResource>>,
    mut done: Local<bool>,
) {
    if *done || local.0.0 == 0 || time.elapsed_secs() < CLIENT_JOURNAL_AT {
        return;
    }
    if let Some(j) = journal {
        author_marker(&j, "C1");
        *done = true;
        info!("[test] client authored journal entry C1 (expect host to receive it)");
    }
}

// ── Shared ────────────────────────────────────────────────────────────────────

fn report_session(
    local: Res<lunco_core_session::LocalSession>,
    mut mine: ResMut<MySession>,
    mut last: Local<u64>,
) {
    let cur = local.0.0;
    if cur != 0 {
        mine.0 = cur; // latch the assigned id; never overwrite with a disconnect's 0
    }
    if cur != *last {
        *last = cur;
        info!("[smoke] LocalSession now = {cur}");
    }
}

fn exit_after_timeout(
    time: Res<Time>,
    mut exit: MessageWriter<AppExit>,
    maxx: Option<Res<MaxProxyX>>,
    mine: Res<MySession>,
    registry: Option<Res<lunco_core_session::SessionRegistry>>,
    q_proxies: Query<&RoverGid, With<TestRover>>,
    journal: Option<Res<JournalResource>>,
    proof: Res<ReleaseProof>,
    cases: Option<Res<ControlCases>>,
    host: Option<Res<HostVerdict>>,
    faults: Res<lunco_core::RuntimeFaults>,
) {
    if time.elapsed_secs() <= RUN_SECS {
        return;
    }
    // The client's last replay probe raises one fault on purpose.
    let probe_fault = cases
        .as_ref()
        .is_some_and(|cases| cases.fault_replay.is_some());
    if let Some(fault) = &faults.first
        && !(probe_fault && fault.kind == REPLAY_EXCHANGE_FAULT)
    {
        error!("[test] RESULT: FAIL — runtime fault: {fault:?}");
        exit.write(AppExit::error());
        return;
    }
    if let Some(host) = host {
        if host.0 == Some(true) {
            info!(
                "[test] HOST RESULT: PASS — capture of remote controls + deleted endpoint + takeover all hold"
            );
        } else {
            warn!("[test] HOST RESULT: FAIL — see CAPTURE and ENDPOINTS above");
            exit.write(AppExit::error());
            return;
        }
    }
    // Only the client renders a verdict (it's the peer that observes both the
    // snapshot result and the synced ownership table).
    if let (Some(m), Some(reg)) = (maxx, registry) {
        let me = SessionId(mine.0);
        let g2_owner = reg.owner_of(G2_GID);
        let g1_owner = reg.owner_of(G1_GID);

        let g2_moved = m.g2 > 0.5; // owned + driven + snapshot round-trip
        let g1_still = m.g1 < 0.1; // unauthorized drive rejected → no motion
        let g2_mine = g2_owner == Some(me); // ownership broadcast adopted
        let g1_host = g1_owner == Some(SessionId::LOCAL); // host kept its rover
        // B5: the host despawned G3 mid-run; its proxy must be gone on the client.
        let g3_despawned = !q_proxies.iter().any(|g| g.0 == G3_GID);

        // Journal plane: the host's authored edit (marker `H1`) must have
        // reached this client over the wire (host→client journal sync); this
        // client only ever authors `C1`. Checked by CONTENT, not authorship —
        // journal authors are persistent MACHINE-unique identities
        // (db316619), so two smoke processes on one box share the author id
        // and a `foreign author` test can never pass in the standard
        // single-machine invocation (it failed spuriously from 2026-07-02
        // until 2026-07-11 while the plane itself worked). The client→host
        // leg is checked on the host side (`HOST-JOURNAL peer_entries`).
        let journal_from_host = journal
            .as_ref()
            .map(|j| {
                j.with_read(|jj| {
                    jj.entries().any(|e| {
                        matches!(&e.kind, EntryKind::Op { op, .. }
                            if op.get("marker").and_then(|m| m.as_str()) == Some("H1"))
                    })
                })
            })
            .unwrap_or(false);

        // The scripted (rhai) merge policy must be active on this peer, and the
        // convergent merged order is what it dictates (concurrent edits ordered by
        // author DESCENDING) — proving the journal plane ran WITH the scripted
        // conflict-resolution strategy over the wire.
        let (policy_active, markers) = journal
            .as_ref()
            .map(|j| {
                j.with_read(|jj| {
                    let active = matches!(jj.merge_strategy(), MergeStrategy::Scripted(policy) if policy.hook_id == SMOKE_MERGE_HOOK);
                    let order = jj
                        .merged_order()
                        .iter()
                        .filter_map(|e| match &e.kind {
                            EntryKind::Op { op, .. } => {
                                op.get("marker").and_then(|m| m.as_str()).map(String::from)
                            }
                            _ => None,
                        })
                        .collect::<Vec<_>>();
                    (active, order)
                })
            })
            .unwrap_or((false, Vec::new()));

        info!(
            "[test] checks: g2_moved={g2_moved} (x={:.2})  g1_still={g1_still} (x={:.2})  \
             g2_mine={g2_mine} (owner={g2_owner:?}, me={me})  g1_host={g1_host} (owner={g1_owner:?})  \
             g3_despawned={g3_despawned}  journal_from_host={journal_from_host}  \
             policy_active={policy_active}  merged_markers={markers:?}",
            m.g2, m.g1
        );

        info!(
            "[test] CONTROL release_ack={} stable={} replay={} batch_rejected={}",
            proof.acknowledged, proof.stable, proof.replay_ok, proof.batch_rejected
        );
        let cases_passed = cases.as_ref().is_some_and(|cases| cases.passed());
        if let Some(cases) = &cases {
            info!(
                "[test] CASES prediction_replay={:?} faulted_replay={:?} holds_retired={:?} \
                 late_packet_refused={:?} regained={:?}",
                cases.replay,
                cases.fault_replay,
                cases.holds_retired,
                cases.late_refused,
                cases.regained
            );
        }
        if cases_passed
            && proof.acknowledged
            && proof.stable
            && proof.replay_ok
            && proof.batch_rejected
            && g2_moved
            && g1_still
            && g2_mine
            && g1_host
            && g3_despawned
            && journal_from_host
            && policy_active
        {
            info!(
                "[test] RESULT: PASS — exclusive possession + ownership-gated drive + sync + despawn-repl + journal-sync (scripted merge policy) all hold"
            );
        } else {
            warn!("[test] RESULT: FAIL — see checks above");
            exit.write(AppExit::error());
            return;
        }
    }
    info!("[smoke] timeout reached, exiting");
    exit.write(AppExit::Success);
}
