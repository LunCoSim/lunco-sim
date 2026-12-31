//! Wire-fed prediction state owned by the transport-independent netcode core.
//!
//! These types are produced and consumed exclusively by this crate: the wire
//! snapshot sample, prediction contact gate, desync gauge, and reconcile
//! residual. Resources here are initialized by the plugins whose systems read
//! them (the `lunco-networking` sync adapter and
//! [`crate::prediction::NetcodePredictionPlugin`]).

use bevy::prelude::*;
use std::collections::HashMap;

/// **Contact-prediction eligibility:** this non-owned replicated body *may* be
/// promoted to a locally-`Dynamic` [`lunco_core_session::PredictedDynamic`] body, but
/// **only from the moment an [`lunco_core_session::OwnedLocally`] body comes near it
/// until it rests again** (`promote_contacting_proxies`).
/// The rest of the time it stays a kinematic snapshot proxy — perfectly synced to
/// authority, no drift.
///
/// Why this exists (the fix for the "predict-all → drift then chaos" bug): the
/// earlier design flipped *every* non-owned rover/prop to `PredictedDynamic` the
/// moment it was seen, so N mutually-colliding Dynamic bodies free-ran local
/// physics reconciled only against a ~0.18 s-stale curve — the solver pushed the
/// pile apart faster than the bounded correction could pull it back → chaos.
/// Kinematic proxies (pose forced by snapshots) provably cannot drift; the ONLY
/// reason to make a body Dynamic is so it *yields* when your owned rover shoves
/// it. So we gate that Dynamic window to the exact interval a shove is happening,
/// against exactly one pusher — the stable regime. On promotion the body gains
/// `PredictedDynamic` (every proxy-driving seam already excludes that marker); when
/// it is handed back it loses it and `drive_kinematic_proxies` re-seats it on the
/// authoritative curve.
///
/// Stamped by `maintain_predicted_dynamic` (free props) and
/// `maintain_predicted_vehicles` (remote raycast rovers) on the same eligible set
/// they used to promote outright — cosim/opaque ([`lunco_core_session::NotPredictable`]),
/// articulated ([`lunco_core_session::ArticulatedVehicle`], which flips if made Dynamic),
/// owned, and static bodies are all excluded there. Removed when this peer
/// possesses the body (the input-matched [`lunco_core_session::OwnedLocally`] path takes
/// over). Client-only; stamped and read only by this crate's prediction systems.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct ContactPredictable;

/// One replicated transform sample to apply on a client, keyed by
/// [`lunco_core::GlobalEntityId`] raw `u64`. Pushed by the wire layer; applied by
/// this crate's snapshot ingest/interpolation (which sets avian `Position` so the
/// physics sync doesn't overwrite it).
#[derive(Clone, Copy, Debug)]
pub struct SnapshotSample {
    pub gid: u64,
    /// Host `SimTick` this batch was generated at (60 Hz). The client interpolates
    /// in this tick-derived timebase rather than local receipt time, so bursty /
    /// render-throttled delivery (several 20 Hz snapshots arriving in one frame,
    /// e.g. when the sending peer's window is unfocused) still reconstructs smooth
    /// motion instead of collapsing to one effective sample per burst.
    pub tick: u64,
    pub t: [f32; 3],
    pub r: [f32; 4],
    /// Canonical f64 linear velocity from the native backend in this peer's active physics frame.
    pub lv: [f64; 3],
    /// Canonical f64 angular velocity from the native backend in this peer's active physics frame.
    pub av: [f64; 3],
    /// The highest input `seq` the host has applied for this gid (0 = none). The
    /// owning client uses it to drop acked inputs and replay the rest.
    pub last_input_seq: u32,
    /// How many of the host's physics steps, including this snapshot's, have
    /// integrated `last_input_seq` (0 = none).
    pub input_steps: u32,
    /// Authoritative f64 position after automatic conversion into this peer's
    /// `ActivePhysicsFrame`. `t` is only the terminal f32 render projection;
    /// `pos` is the physics truth seated into Avian.
    pub pos: [f64; 3],
}

/// Inbound transform samples awaiting application on a client.
#[derive(Resource, Default)]
pub struct IncomingSnapshots(pub Vec<SnapshotSample>);

/// One coupled system the host has paused, with every member that has a stable
/// identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostPausedSystem {
    pub condition: String,
    pub detail: String,
    pub members: Vec<u64>,
}

/// Client-only: the systems the host has paused, as it last reported them.
#[derive(Resource, Default, Debug)]
pub struct HostPausedSystems(pub Vec<HostPausedSystem>);

/// The joints of this world that broke and have a stable identity.
pub type BrokenJoints<'w, 's> =
    Query<'w, 's, &'static lunco_core::GlobalEntityId, With<lunco_physics::JointBroken>>;

/// The stable identities of `broken`, in order.
pub fn broken_joint_ids(broken: &BrokenJoints) -> Vec<u64> {
    let mut joints: Vec<_> = broken.iter().map(|gid| gid.get()).collect();
    joints.sort_unstable();
    joints
}

/// Client-only: the joints that broke on the host, by stable identity, as it
/// last reported them.
#[derive(Resource, Default, Debug)]
pub struct HostBrokenJoints(pub Vec<u64>);

/// The replicated vessels of this world that accept commands.
pub type CommandedVessels<'w, 's> = Query<
    'w,
    's,
    (
        &'static lunco_core::GlobalEntityId,
        &'static lunco_port_core::InputPorts,
    ),
    With<lunco_core_session::NetReplicate>,
>;

/// The stable identity of a vessel and the present value of each of its command
/// inputs, ordered by port name.
pub type VesselInputs = (u64, Vec<(String, f64)>);

/// The command inputs of `vessels`, ordered by identity.
pub fn vessel_inputs(vessels: &CommandedVessels) -> Vec<VesselInputs> {
    let mut entries: Vec<_> = vessels
        .iter()
        .map(|(gid, inputs)| {
            let mut values: Vec<_> = inputs
                .values
                .iter()
                .map(|(name, value)| (name.to_string(), *value))
                .collect();
            values.sort_unstable_by(|left, right| left.0.cmp(&right.0));
            (gid.get(), values)
        })
        .collect();
    entries.sort_unstable_by_key(|(gid, _)| *gid);
    entries
}

/// The programs of this world that have several models, and the one that runs.
pub type ProgramsWithModels<'w, 's> = Query<
    'w,
    's,
    (
        &'static lunco_core::GlobalEntityId,
        &'static lunco_cosim_core::RunningProgramModel,
    ),
>;

/// The running model of each of `programs`, by stable identity.
pub fn running_program_models(
    programs: &ProgramsWithModels,
) -> std::collections::BTreeMap<u64, lunco_cosim_core::RunningProgramModel> {
    programs
        .iter()
        .map(|(gid, running)| (gid.get(), running.clone()))
        .collect()
}

/// Client-only: the command inputs of the host's vessels by stable identity, as
/// it last reported them.
#[derive(Resource, Default, Debug)]
pub struct HostVesselInputs(pub std::collections::BTreeMap<u64, Vec<(String, f64)>>);

/// Which prediction path a divergence sample came from (see [`DivergenceStats`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum PredictionKind {
    /// The body this peer owns and drives (`OwnedLocally`) — error measured at the
    /// **acked input seq**, so the client's legitimate latency lead cancels.
    #[default]
    Owned,
    /// A free locally-simulated body (`PredictedDynamic`: props, bumped rocks,
    /// remote rovers under the contact gate) — error measured against the delayed
    /// authoritative curve it is being reconciled onto.
    Free,
}

/// Per-body divergence gauge for one gid.
#[derive(Clone, Copy, Debug, Default)]
pub struct BodyDivergence {
    pub kind: PredictionKind,
    /// Most recent |authority − prediction| (m).
    pub last_m: f32,
    /// Worst value seen since the body started being predicted.
    pub max_m: f32,
    /// Consecutive samples above [`DivergenceStats::warn_m`].
    pub over_streak: u32,
    /// How many times this body was force-rebaselined (hard snap to authority).
    pub rebaselines: u32,
}

/// CLIENT-side desync detection (review N3).
///
/// Before this there was **no way to observe a desync in the field**: the only
/// backstop was a *silent* per-body snap, and the owned-body half of it could be
/// permanently disabled by the stale-ack bug (see
/// [`lunco_core_session::AppliedInputSeq`]). A client
/// could drift indefinitely and nothing said so — not a log line, not a counter.
///
/// Every client-side reconcile feeds a sample here, so each locally-simulated body
/// carries a live error, a running max, and a rebaseline count. Sustained error
/// past [`Self::warn_m`] is logged once per body per streak — the "I diverged"
/// signal — and the existing snap/teleport paths count themselves as rebaselines.
///
/// **Deliberately not a wire state-hash.** A rolling digest of the host's pose set
/// would tell the client only what each snapshot already tells it, body by body,
/// with authority attached — and a client cannot recompute a host digest for
/// *interpolated* bodies at all (it holds no tick-aligned local state for them; it
/// holds the host's). Comparing local simulation against received authority is the
/// same test, cheaper, and it names the body that diverged. Empty on host/standalone.
#[derive(Resource, Debug)]
pub struct DivergenceStats {
    /// gid → gauge.
    pub bodies: HashMap<u64, BodyDivergence>,
    /// Error (m) above which a sample counts as divergence.
    pub warn_m: f32,
    /// Consecutive over-threshold samples before the client says so out loud.
    pub warn_streak: u32,
}

impl Default for DivergenceStats {
    fn default() -> Self {
        // 1.0 m is comfortably above the reconcile dead-zones (0.40 m) and the
        // measured free-driving prediction error (~13–27 cm per 20 Hz ack), and well
        // below the 6 m gross-desync snap — so a sustained metre of error is real
        // divergence, not noise, and it is reported BEFORE the snap papers over it.
        Self {
            bodies: HashMap::new(),
            warn_m: 1.0,
            warn_streak: 5,
        }
    }
}

impl DivergenceStats {
    /// Record one |authority − prediction| sample for `gid`. Returns `true` exactly
    /// on the sample where the body crosses into a sustained divergence (so the
    /// caller logs once per streak, not once per tick).
    pub fn observe(&mut self, gid: u64, kind: PredictionKind, err_m: f32) -> bool {
        let warn_m = self.warn_m;
        let warn_streak = self.warn_streak;
        let b = self.bodies.entry(gid).or_default();
        b.kind = kind;
        b.last_m = err_m;
        b.max_m = b.max_m.max(err_m);
        if err_m > warn_m {
            b.over_streak += 1;
            b.over_streak == warn_streak
        } else {
            b.over_streak = 0;
            false
        }
    }

    /// Note that `gid` was force-rebaselined (hard snap / teleport to authority).
    pub fn note_rebaseline(&mut self, gid: u64) {
        let b = self.bodies.entry(gid).or_default();
        b.rebaselines += 1;
        b.over_streak = 0;
    }

    /// The worst live divergence `(gid, metres)` — the gauge the diagnostics export.
    pub fn worst(&self) -> Option<(u64, f32)> {
        self.bodies
            .iter()
            .max_by(|a, b| a.1.last_m.total_cmp(&b.1.last_m))
            .map(|(&g, b)| (g, b.last_m))
    }

    /// Forget a body (despawn / no longer predicted).
    pub fn forget(&mut self, gid: u64) {
        self.bodies.remove(&gid);
    }
}

/// A reconciliation residual parked on a predicted body, drained a little per
/// fixed tick in **physics space** (`Position`/`Rotation`), never on `Transform`.
///
/// **Why not `Transform`.** The sandbox runs
/// `PhysicsInterpolationPlugin::interpolate_all()`, so `bevy_transform_interpolation`
/// owns every body's `Transform` at render rate and treats ANY external `Transform`
/// write as a teleport — resetting its easing. An offset written there therefore
/// *disabled* interpolation for the corrected body (≈ continuously while driving)
/// and the rover rendered at raw fixed-tick steps: the "jitters while just holding
/// the key" the host never showed. Parking the residual here and nudging
/// `Position`/`Rotation` lets avian writeback + interpolation render it smoothly
/// with no second writer anywhere.
///
/// The prediction systems in this crate are the sole owner and consumer of the
/// correction accumulator.
#[derive(Component, Clone, Copy, Debug, Default)]
pub struct PendingCorrection {
    /// Remaining position delta to apply (world metres).
    pub pos: Vec3,
    /// Remaining orientation delta (applied as `rot * current`).
    pub rot: Quat,
}

impl PendingCorrection {
    /// Residual small enough to drop the component (the drain is done).
    pub fn is_negligible(&self) -> bool {
        self.pos.length_squared() < 1e-8 && self.rot.angle_between(Quat::IDENTITY) < 1e-4
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const R1: u64 = 0xA1;

    // ── Desync gauge (review N3) ──────────────────────────────────────────────

    /// A body that keeps diverging past the threshold raises the "I diverged" signal
    /// exactly ONCE per streak (so the caller logs, rather than spamming per tick),
    /// and a body that returns to tolerance resets — with the max preserved.
    #[test]
    fn divergence_gauge_signals_once_per_sustained_streak() {
        let mut stats = DivergenceStats::default();
        let over = stats.warn_m + 0.5;
        let mut signals = 0;
        for _ in 0..(stats.warn_streak * 3) {
            if stats.observe(R1, PredictionKind::Owned, over) {
                signals += 1;
            }
        }
        assert_eq!(
            signals, 1,
            "one signal per sustained divergence, not one per tick"
        );
        assert_eq!(stats.worst(), Some((R1, over)));

        // Back in tolerance → streak resets, max is remembered.
        assert!(!stats.observe(R1, PredictionKind::Owned, 0.01));
        assert_eq!(stats.bodies[&R1].over_streak, 0);
        assert_eq!(stats.bodies[&R1].max_m, over);
        // A hard snap to authority is a rebaseline, and it is counted (it used to be
        // entirely silent — the netcode's loudest symptom, invisible in the field).
        stats.note_rebaseline(R1);
        assert_eq!(stats.bodies[&R1].rebaselines, 1);
    }
}
