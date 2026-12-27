//! Client-side netcode: snapshot interpolation, prediction, rollback,
//! reconciliation and correction smoothing over avian bodies.
//!
//! The scene/document command layer supplies replicated-spawn instantiation;
//! this module owns the client half of the wire. `sync.rs` produces the
//! `IncomingSnapshots` this module consumes, and the shared
//! [`lunco_core_runtime::NetcodeSet`] preserves ordering between the two systems.
//!
//! Compiled unconditionally (no `networking` feature gate): every dependency it
//! names is a non-optional dependency of this crate, and all of its systems are
//! self-guarding no-ops on host/standalone.

use avian3d::physics_transform::{Position, Rotation};
use avian3d::prelude::{
    AngularVelocity, ComputedCenterOfMass, ContactGraph, JointDisabled, LinearVelocity,
    PhysicsSystems, RigidBody, SubstepCount,
};
use avian3d::schedule::{Physics, PhysicsSchedule, Substeps};
use bevy::math::{DQuat, DVec3};
use bevy::prelude::*;
use lunco_core::{Command, on_command, register_commands};
use lunco_spatial::coords::GridPos;
use std::collections::{HashMap, HashSet, VecDeque};

/// Client: force replicated proxies to `Kinematic` so the host-authoritative
/// transform (applied via snapshots) is not fought by local physics
/// integration — and, crucially, so the proxy does **not** free-fall under
/// gravity while the host is idle (snapshots pause under `only_if_changed`).
///
/// Re-asserts every frame rather than keying on `Changed<RigidBody>`: the USD
/// rover's cosim/flight-software re-inserts a `Dynamic` body *after* the asset
/// loads, which a one-shot `Changed` filter races and misses — leaving the
/// proxy dynamic and sinking through the floor. The `!Kinematic` guard makes
/// the steady state a no-op.
pub fn force_kinematic_proxies(
    role: Res<lunco_core_session::NetworkRole>,
    // Host-loss quiescence: when the client has no host, zero proxy velocities so
    // nothing dead-reckons/glides off (the disconnected cosim ball otherwise
    // launched to ~-195 km). The kinematic pin then holds them at their last
    // replicated pose until reconnect; the driver is gated off in parallel.
    status: Res<lunco_core_session::NetStatus>,
    mut commands: Commands,
    mut q: Query<
        (
            Entity,
            &RigidBody,
            Option<&mut LinearVelocity>,
            Option<&mut AngularVelocity>,
        ),
        // Predict-own: the rover this client possesses (`OwnedLocally`) is
        // excluded — it runs its own avian step as a `Dynamic` body instead of
        // being pinned `Kinematic`. Phase B: a free predicted prop
        // (`PredictedDynamic`, e.g. a ball you bump) is likewise excluded — it
        // runs local physics + state-reconcile.
        (
            With<lunco_core_session::NetReplicate>,
            Without<lunco_core_session::OwnedLocally>,
            Without<lunco_core_session::PredictedDynamic>,
        ),
    >,
) {
    if !matches!(*role, lunco_core_session::NetworkRole::Client) {
        return;
    }
    let frozen = !status.connected; // host lost → quiesce
    for (e, rb, lin, ang) in q.iter_mut() {
        // `RigidBody` is an immutable Avian component — replace it via `insert`.
        if !matches!(*rb, RigidBody::Kinematic) {
            commands.entity(e).try_insert(RigidBody::Kinematic);
        }
        if frozen {
            // No authority to follow — pin velocity to zero so the body holds.
            if let Some(mut l) = lin {
                l.0 = Vec3::ZERO;
            }
            if let Some(mut a) = ang {
                a.0 = Vec3::ZERO;
            }
        }
        // NOTE (Step 1): when connected, velocity is NOT zeroed here. The proxy's velocity is
        // now *driven* every fixed tick toward the snapshot curve by
        // `drive_kinematic_proxies` (closed loop — a resting body's curve is flat so
        // it commands v≈0 anyway), which is what lets the proxy's motion enter
        // contact resolution. Zeroing it here would fight that driver.
    }
}

/// One buffered transform sample for client-side interpolation, stamped with the
/// host's **generation time** (its `SimTick` on the [`SimulationTimeline`](lunco_core_runtime::SimulationTimeline)), NOT the local
/// receipt time. Tick-stamping is what makes interpolation robust to bursty /
/// render-throttled delivery: when the sending peer's window is unfocused, several
/// 20 Hz snapshots arrive in one frame, but they carry distinct host ticks, so the
/// bracket search below still spaces them correctly instead of collapsing them to
/// one effective sample (which produced the visible proxy "jumps").
#[derive(Clone, Copy)]
struct InterpSample {
    /// Host generation time in seconds (`SimulationTimeline::seconds_at(tick)`). The
    /// interpolation/extrapolation clock (`render_t`) lives in this same timebase.
    gen_t: f64,
    /// f32 RENDER-LOCAL pose — deliberately NOT a frame newtype: this is the wire
    /// `t` offset currency (cell-relative), kept raw so
    /// `reconcile_owned_prediction` compares it against the f32
    /// predicted-Transform history apples-to-apples. Never mix with `pos_world`.
    pos: Vec3,
    rot: Quat,
    /// Authoritative **grid-absolute** position (avian f64 `Position`, gap A) —
    /// the remote-proxy interpolation seats `Position` from this so
    /// lunar/orbital-scale bodies keep f64 precision instead of collapsing to the
    /// f32 render-local `pos`.
    pos_world: GridPos,
    /// Authoritative velocities from the snapshot (owned-rover prediction uses
    /// these; remote interpolation ignores them).
    lv: DVec3,
    av: DVec3,
    /// Highest input seq the host applied for this gid as of this snapshot (the
    /// reconcile ack). 0 = none.
    last_input_seq: u32,
    /// How many of the host's physics steps, including this snapshot's, have
    /// integrated `last_input_seq` (0 = none).
    input_steps: u32,
}

/// Per-[`lunco_core::GlobalEntityId`] ring of recent snapshot samples. The
/// client renders replicated bodies by interpolating ~[`INTERP_DELAY`] in the
/// past instead of hard-snapping to each 20 Hz snapshot (which looked like
/// teleport "jumps"). Client-only; stays empty on host/standalone.
#[derive(Resource, Default)]
pub struct InterpBuffers(HashMap<u64, VecDeque<InterpSample>>);

/// Render at least this far behind the host so two samples normally bracket the
/// render instant to interpolate between (≈3–4 snapshots at the 20 Hz default).
/// A link that delivers snapshots late adds its measured lateness on top, up to
/// [`INTERP_DELAY_MAX`].
const INTERP_DELAY: f64 = 0.18;
/// Largest delay the playback clock grows to on a link with late snapshots. The
/// per-body buffers ([`INTERP_MAX_SAMPLES`]) hold more history than this.
const INTERP_DELAY_MAX: f64 = 0.5;
/// Per-tick easing of the render instant toward its target. The target moves at
/// real time, so this only absorbs a changed delay or a re-estimated host clock.
const CLOCK_EASE: f64 = 0.03;
/// Largest share of real time by which that easing may speed playback up or
/// slow it down, so a correction is never seen as a lurch.
const CLOCK_SLEW: f64 = 0.05;
/// If the render instant is more than this far from its target (seconds), snap
/// instead of easing — e.g. a long stall or a tick discontinuity.
const CLOCK_SNAP: f64 = 1.0;
/// Snapshot arrivals that define the host clock estimate (about 3 s at 20 Hz).
const CLOCK_OFFSET_WINDOW: usize = 64;
/// Snapshot arrivals whose worst lateness sets the delay (about 25 s at 20 Hz).
/// The delay holds for that long after a late arrival, so lateness that recurs
/// within the window never starves the buffer.
const LATENESS_WINDOW: usize = 512;

/// Shared interpolation playback clock, in the host-tick timebase.
///
/// `t` is the render instant that `drive_kinematic_proxies` (FixedUpdate) and
/// `interpolate_proxies` (render) both read, so physics-driven and
/// Transform-written proxies sample one instant.
///
/// The clock runs at this peer's own fixed rate. Each snapshot arrival
/// ([`Self::observe_arrival`], from `ingest_snapshots`) measures the offset
/// between the host's generation time and this peer's simulation time, which is
/// the fixed clock's elapsed time plus the time it has yet to step
/// ([`simulation_now`]). The largest offset of the recent window is the
/// least-delayed arrival and stands for the host clock.
/// How far later than that the other snapshots arrive is the link's lateness,
/// and the render instant stays that much further behind. The arrival time of
/// one snapshot therefore never changes the playback speed by more than
/// [`CLOCK_SLEW`].
#[derive(Resource, Clone, Debug)]
pub struct ProxyPlaybackClock {
    /// Render instant (seconds, host-tick timebase), never past the freshest sample.
    pub t: f64,
    pub init: bool,
    /// Render instant before the freshest-sample bound, advancing at real time.
    free: f64,
    /// Freshest host generation time seen.
    newest: f64,
    /// Host-minus-local offsets of the latest arrivals, as a ring.
    offsets: [f64; CLOCK_OFFSET_WINDOW],
    /// Lateness of the latest arrivals against the host clock estimate, as a ring.
    lateness: [f64; LATENESS_WINDOW],
    /// Arrivals observed since the clock was reset.
    arrivals: usize,
}

impl Default for ProxyPlaybackClock {
    fn default() -> Self {
        Self {
            t: 0.0,
            init: false,
            free: 0.0,
            newest: f64::NEG_INFINITY,
            offsets: [0.0; CLOCK_OFFSET_WINDOW],
            lateness: [0.0; LATENESS_WINDOW],
            arrivals: 0,
        }
    }
}

impl ProxyPlaybackClock {
    /// Interpolation delay in force: the baseline plus the measured lateness.
    pub fn delay(&self) -> f64 {
        let lateness = self.lateness[..self.arrivals.min(LATENESS_WINDOW)]
            .iter()
            .copied()
            .fold(0.0, f64::max);
        (INTERP_DELAY + lateness).min(INTERP_DELAY_MAX)
    }

    fn host_offset(&self) -> f64 {
        self.offsets[..self.arrivals.min(CLOCK_OFFSET_WINDOW)]
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max)
    }

    /// Record that a snapshot generated at host time `gen_t` arrived at local
    /// simulation time `now`. Only a snapshot fresher than every earlier one is
    /// a measurement.
    pub fn observe_arrival(&mut self, gen_t: f64, now: f64) {
        if !gen_t.is_finite() || gen_t <= self.newest {
            return;
        }
        let offset = gen_t - now;
        let lateness = if self.arrivals > 0 {
            (self.host_offset() - offset).max(0.0)
        } else {
            0.0
        };
        self.offsets[self.arrivals % CLOCK_OFFSET_WINDOW] = offset;
        self.lateness[self.arrivals % LATENESS_WINDOW] = lateness;
        self.arrivals += 1;
        self.newest = gen_t;
    }
}

/// This peer's simulation time now: what the fixed clock has stepped plus what
/// it has accumulated and not stepped yet. A burst of catch-up ticks or a
/// backlog therefore does not move it.
fn simulation_now(fixed: &Time<Fixed>) -> f64 {
    fixed.elapsed_secs_f64() + fixed.overstep().as_secs_f64()
}

/// Advance the shared playback clock by one fixed tick of `dt` seconds that
/// ends at local simulation time `now`. Returns
/// `(render_instant, snapped)` — `snapped == true` on the first sample or a large
/// desync, which the FixedUpdate driver turns into a teleport instead of a
/// velocity command. `None` until a snapshot arrival has been observed. Pure
/// given its args so it is unit-testable. `newest_gen` is the freshest host
/// generation time across all buffered bodies (the busiest body anchors the
/// clock — a resting body stops emitting). Advanced once per fixed tick by
/// `drive_kinematic_proxies`.
fn advance_playback_clock(
    clock: &mut ProxyPlaybackClock,
    newest_gen: f64,
    now: f64,
    dt: f64,
) -> Option<(f64, bool)> {
    if !newest_gen.is_finite() || clock.arrivals == 0 {
        return None; // no samples yet
    }
    let target = now + clock.host_offset() - clock.delay();
    let snapped = !clock.init || (target - (clock.free + dt)).abs() > CLOCK_SNAP;
    if snapped {
        // First run, or a large desync (long stall / tick discontinuity): snap.
        clock.free = target;
        clock.init = true;
    } else {
        clock.free += dt;
        let slew = CLOCK_SLEW * dt;
        clock.free += ((target - clock.free) * CLOCK_EASE).clamp(-slew, slew);
    }
    // Never render past the freshest sample we hold, and never back in time
    // except across a snap.
    let bounded = clock.free.min(newest_gen);
    clock.t = if snapped {
        bounded
    } else {
        clock.t.max(bounded)
    };
    Some((clock.t, snapped))
}

/// If a kinematic proxy's `Position` is further than this (metres) from where its
/// curve says it should be *right now*, teleport it instead of trying to close the
/// gap with one tick of velocity (which would be a huge, contact-disrupting kick).
/// Covers first sight, a long stall, and authoritative discontinuities.
const PROXY_SNAP_DIST: f64 = 2.0;

/// Time constant (seconds) for easing a proxy's residual position/orientation error
/// onto its curve. The proxy moves at the curve's **feed-forward velocity** (the
/// host's authoritative chassis velocity) and this softly corrects the small
/// leftover error over ~TAU — instead of a deadbeat `(target−pos)/h` that demanded
/// the whole gap in one tick (~50 m/s, which jittered and tunneled through
/// contacts). ~0.08 s ≈ 5 ticks at 60 Hz: snappy enough to track, soft enough not
/// to spike.
const PROXY_CORRECT_TAU: f64 = 0.08;

/// Cap (m/s) on the soft-correction term so that a proxy near the snap threshold
/// (error approaching `PROXY_SNAP_DIST`) still corrects gently rather than with a
/// big velocity; gross errors are handled by the teleport branch, not this.
const PROXY_CORRECT_MAX: f64 = 4.0;

/// Absolute cap (m/s) on a proxy's commanded velocity. No rover moves this fast;
/// the cap exists so a *diverging authoritative body* (e.g. a runaway cosim
/// balloon whose host-side physics blew up — a separate, known bug) can't fling
/// its proxy across the scene at hundreds of m/s. Past this the body is far enough
/// off that the teleport branch reseats it instead.
const PROXY_MAX_SPEED: f64 = 50.0;

/// Angular velocity (rad/s, world axis-angle) that rotates `from` onto `to` in one
/// step of `h` seconds: `ω = axis · θ / h` where `q_err = to · from⁻¹`. Takes the
/// **shortest arc** (negate `q_err` if `w < 0`, since `q` and `−q` are the same
/// orientation but the naive angle would be the long way round). Returns zero for a
/// zero rotation. Used by `drive_kinematic_proxies` to drive a kinematic
/// proxy's `AngularVelocity` so its orientation tracks the snapshot curve through
/// the solver (and its spin enters contact resolution) instead of being teleported.
fn ang_vel_to_track(from: Quat, to: Quat, h: f64) -> DVec3 {
    let difference = to * from.inverse();
    let shortest = if difference.w < 0.0 {
        -difference
    } else {
        difference
    };
    shortest.to_scaled_axis().as_dvec3() / h
}

/// Sample the interpolation curve for one body's buffer at host-tick time `t`.
/// Shared by the render path ([`interpolate_proxies`]) and the FixedUpdate
/// velocity driver (`drive_kinematic_proxies`, Step 1.4) so both read the **same**
/// target pose. Returns `(pos_world, rot, lv, av)` or `None` when the buffer holds
/// nothing usable (empty / all-future-and-no-bracket collapses to None).
///
/// Position uses **cubic Hermite** through the bracketing samples' positions *and
/// velocities* `(a.pos, a.lv) → (b.pos, b.lv)` — so a body that is turning/accel-
/// erating follows a smooth curve that honours the sampled velocity at each end,
/// instead of the straight chord a plain lerp draws (which under-shoots arcs and
/// kinks at every sample). Rotation stays slerp (orientation is scale-free; a
/// cubic quaternion spline isn't worth the cost at 20 Hz). `lv`/`av` are the
/// bracketing-start sample's velocities (animation hint + driver feed-forward).
///
/// Starvation (render_t past the newest sample) keeps the existing linear glide
/// along `a.lv`, capped by [`INTERP_MAX_EXTRAPOLATION`] (time) and
/// [`INTERP_MAX_EXTRAP_DIST`] (distance) — a single sample has no second point for
/// a cubic, and an unbounded cubic extrapolation would fly off.
fn sample_curve(buf: &VecDeque<InterpSample>, t: f64) -> Option<(GridPos, Quat, DVec3, DVec3)> {
    // Samples are time-ordered: `a` = latest at/just before t, `b` = first after.
    let mut a: Option<&InterpSample> = None;
    let mut b: Option<&InterpSample> = None;
    for s in buf.iter() {
        if s.gen_t <= t {
            a = Some(s);
        } else {
            b = Some(s);
            break;
        }
    }
    match (a, b) {
        (Some(a), Some(b)) => {
            let span = (b.gen_t - a.gen_t).max(1e-5);
            let s = ((t - a.gen_t) / span).clamp(0.0, 1.0);
            // Cubic Hermite. Tangents are velocity·span (curve param is s∈[0,1],
            // ds = dt/span, so dp/ds = v·span). lv is units/sec.
            let p0 = a.pos_world.0;
            let p1 = b.pos_world.0;
            let m0 = a.lv * span;
            let m1 = b.lv * span;
            let s2 = s * s;
            let s3 = s2 * s;
            let h00 = 2.0 * s3 - 3.0 * s2 + 1.0;
            let h10 = s3 - 2.0 * s2 + s;
            let h01 = -2.0 * s3 + 3.0 * s2;
            let h11 = s3 - s2;
            let pos = p0 * h00 + m0 * h10 + p1 * h01 + m1 * h11;
            let rot = a.rot.slerp(b.rot, s as f32);
            Some((GridPos(pos), rot, a.lv, a.av))
        }
        // t before the oldest sample → snap to oldest.
        (None, Some(b)) => Some((b.pos_world, b.rot, b.lv, b.av)),
        // Starved (t past the newest sample). Glide linearly along the sample's
        // velocity so a mover keeps going instead of freezing then snapping;
        // capped in time and distance so a stalled/diverging body can't fly off.
        (Some(a), None) => {
            let dt = (t - a.gen_t).clamp(0.0, INTERP_MAX_EXTRAPOLATION);
            let mut delta = a.lv * dt;
            let len = delta.length();
            if len > INTERP_MAX_EXTRAP_DIST {
                delta *= INTERP_MAX_EXTRAP_DIST / len;
            }
            Some((a.pos_world + delta, a.rot, a.lv, a.av))
        }
        (None, None) => None,
    }
}
/// Cap per-body history (seconds of buffer at 20 Hz; only the recent tail is read).
const INTERP_MAX_SAMPLES: usize = 16;
/// When the buffer starves (`render_t` past the newest sample — common at 20 Hz
/// with network jitter), extrapolate along the newest sample's velocity for up to
/// this long instead of freezing the body and snapping to the next snapshot. This
/// is what turns a fast mover's ~0.6 m teleport-stutter into smooth motion. Capped
/// so a body whose updates genuinely stopped doesn't fly off.
const INTERP_MAX_EXTRAPOLATION: f64 = 0.25;
/// Hard cap on how far (metres) extrapolation may move a starved proxy, so a
/// diverging/runaway authoritative body can't be flung across the scene. Set
/// GENEROUS: a real rover at ~30 m/s over the 0.25 s time cap legitimately needs
/// ~7 m, so a tight cap (the old 0.5) clipped normal motion and CAUSED ~1 m
/// snap-jumps. This only backstops a catastrophic body (e.g. the diverging
/// cosim balloon), which is a separate bug.
const INTERP_MAX_EXTRAP_DIST: f64 = 8.0;

/// Client: file each incoming snapshot into its per-entity interpolation buffer,
/// stamped with the host's **generation time** (`SimulationTimeline::seconds_at(tick)`), NOT local
/// receipt time. Keying on the host tick means a burst of snapshots that arrive in
/// the same frame (sender render-throttled while unfocused) still land at distinct,
/// correctly-spaced times in the buffer — so [`interpolate_proxies`] brackets them
/// smoothly instead of collapsing the burst into one sample (the proxy "jumps").
pub fn ingest_snapshots(
    mut snaps: ResMut<crate::session::IncomingSnapshots>,
    mut buffers: ResMut<InterpBuffers>,
    mut faults: Option<ResMut<lunco_core::RuntimeFaults>>,
    mut holds: Option<ResMut<lunco_physics::PhysicsHolds>>,
    timeline: Res<lunco_core_runtime::SimulationTimeline>,
    fixed: Res<Time<Fixed>>,
    mut clock: ResMut<ProxyPlaybackClock>,
) {
    if snaps.0.is_empty() {
        return;
    }
    let mut freshest = f64::NEG_INFINITY;
    // Drain in place — the body writes only into `buffers` (a separate
    // resource), never back into `snaps`, so the `.collect::<Vec<_>>()`
    // was a pure-waste allocation per ingest (CQ-216).
    for s in snaps.0.drain(..) {
        let position = DVec3::from_array(s.pos);
        let rotation = Quat::from_array(s.r);
        let linear = DVec3::from_array(s.lv);
        let angular = DVec3::from_array(s.av);
        if !Vec3::from(s.t).is_finite()
            || !lunco_physics::avian_backend_pose_is_valid(position, rotation.as_dquat())
            || !lunco_physics::avian_backend_vector_is_valid(linear)
            || !lunco_physics::avian_backend_vector_is_valid(angular)
        {
            let detail = format!(
                "snapshot for gid {:x} cannot be represented by the native physics backend",
                s.gid
            );
            if let Some(faults) = faults.as_deref_mut() {
                faults.raise(
                    "network-physics-state-invalid",
                    None,
                    "network snapshot",
                    &detail,
                );
            }
            if let Some(holds) = holds.as_deref_mut() {
                holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
            }
            error!("[network] network-physics-state-invalid: {detail}");
            return;
        }
        let buf = buffers.0.entry(s.gid).or_default();
        let gen_t = timeline.seconds_at(lunco_core_runtime::SimTick(s.tick));
        // Drop out-of-order / duplicate snapshots. `SnapChannel` is
        // `UnorderedUnreliable`, so a stale connect-baseline (or a reordered
        // datagram) can arrive *after* a newer periodic snapshot. Appending it
        // would seat an older sample behind the newest one, corrupting the
        // bracket search in `sample_curve` and snapping the proxy backward.
        // `back()` is always the highest tick accepted so far (we only ever
        // push strictly-newer samples and prune from the front), so it is the
        // correct monotonic gate.
        if buf.back().is_some_and(|last| gen_t <= last.gen_t) {
            continue;
        }
        freshest = freshest.max(gen_t);
        buf.push_back(InterpSample {
            gen_t,
            pos: Vec3::from(s.t),
            rot: rotation,
            // Wire boundary: `s.pos` is the raw grid-absolute [f64;3] (byte-locked
            // serde array) — it becomes typed here, at ingest.
            pos_world: GridPos(position),
            lv: linear,
            av: angular,
            last_input_seq: s.last_input_seq,
            input_steps: s.input_steps,
        });
        while buf.len() > INTERP_MAX_SAMPLES {
            buf.pop_front();
        }
    }
    clock.observe_arrival(freshest, simulation_now(&fixed));
}

/// L1: free a despawned proxy's interpolation buffer. `ingest_snapshots` inserts a
/// `VecDeque` per gid on first sight (`entry(gid).or_default()`), but the client
/// Despawn arm (`lunco_networking_sync::sync`) only despawns the entity + cleans the
/// `ApiEntityRegistry` — it never touches `InterpBuffers`, which lives in this
/// crate. Without this the map leaks one ring per ever-seen gid; worse, once
/// interest-management churns proxies in/out, a gid that leaves then re-enters
/// replays its STALE pre-exit samples — the H3 monotonic gate only blocks ticks
/// older than `back()`, so old positions still bracket the fresh sample in
/// `interpolate_proxies` → a visible teleport on the visual-only path (the
/// `PROXY_SNAP_DIST` guard exists only on the physics `drive_kinematic_proxies`
/// path). Pruning on despawn fixes both. `RemovedComponents<GlobalEntityId>` yields
/// entities, not gids, and the despawned entity can no longer be queried, so cache
/// Entity→gid from `Added` — the same incremental pattern `broadcast_despawns` uses.
pub fn prune_interp_buffers_on_despawn(
    mut removed: RemovedComponents<lunco_core::GlobalEntityId>,
    q_added: Query<(Entity, &lunco_core::GlobalEntityId), Added<lunco_core::GlobalEntityId>>,
    mut known: Local<HashMap<Entity, u64>>,
    mut buffers: ResMut<InterpBuffers>,
    mut spins: ResMut<crate::wheel_spin::WheelSpinBuffers>,
) {
    for (entity, gid) in q_added.iter() {
        known.insert(entity, gid.get());
    }
    for entity in removed.read() {
        if let Some(gid) = known.remove(&entity) {
            buffers.0.remove(&gid);
            spins.forget(gid);
        }
    }
}

/// Client: render replicated proxies that have **no `RigidBody`** by writing their
/// `Transform` straight from the interpolation curve, [`INTERP_DELAY`] in the past
/// — turning 20 Hz snapshots into smooth per-frame motion for non-physics bodies
/// (markers, visual-only props). A body with no fresh samples holds its last pose.
///
/// Bodies **with** a `RigidBody` are skipped here: as of Step 1 they are driven
/// through the solver by [`drive_kinematic_proxies`] (velocity toward the same
/// shared curve) and rendered from avian's `Position → Transform` writeback, so
/// their contact velocity is real and they push locally-predicted bodies crisply.
/// This system is **read-only** on [`ProxyPlaybackClock`]; the driver advances the
/// clock once per fixed tick so both paths sample one render instant.
///
/// (The body this client possesses, and free predicted props, are excluded via
/// `q_local_sim` — they're locally simulated + reconciled, not interpolated.)
pub fn interpolate_proxies(
    registry: Res<lunco_api::registry::ApiEntityRegistry>,
    buffers: Res<InterpBuffers>,
    // Shared playback clock, advanced in FixedUpdate by `drive_kinematic_proxies`.
    // Read-only here — this is the render projection of the same instant.
    clock: Res<ProxyPlaybackClock>,
    // Predict-own: the possessed rover is locally simulated + smooth-corrected
    // (`reconcile_owned_prediction`), so it must NOT be dragged back to the
    // `INTERP_DELAY`-old interpolated pose here. Phase B: a free predicted prop
    // (`PredictedDynamic`) is likewise locally simulated + state-reconciled, so it
    // is excluded too.
    q_local_sim: Query<
        (),
        Or<(
            With<lunco_core_session::OwnedLocally>,
            With<lunco_core_session::PredictedDynamic>,
        )>,
    >,
    mut q: Query<(
        &mut Transform,
        Option<&mut Position>,
        Option<&mut Rotation>,
        // Animation motion hint: stamp the snapshot's authoritative chassis
        // velocity here for the wheel-spin model to read (see
        // [`lunco_core_session::ReplicatedChassisMotion`]).
        Option<&mut lunco_core_session::ReplicatedChassisMotion>,
        // Skip physics bodies — they're solver-driven by `drive_kinematic_proxies`.
        Has<RigidBody>,
    )>,
    // Insert the motion hint on first sight of a proxy that lacks it.
    mut commands: Commands,
) {
    if !clock.init {
        return; // clock not started (no samples ingested yet)
    }
    let render_t = clock.t;
    for (gid, buf) in buffers.0.iter() {
        if buf.is_empty() {
            continue;
        }
        let Some(e) = registry.resolve(&lunco_core::GlobalEntityId::from_raw(*gid)) else {
            continue;
        };
        if q_local_sim.contains(e) {
            continue; // locally simulated (owned rover or predicted prop), not interpolated
        }
        let Ok((mut tf, pos, rot, motion, has_rb)) = q.get_mut(e) else {
            continue;
        };
        if has_rb {
            continue; // physics-driven by `drive_kinematic_proxies`; rendered via writeback
        }

        // Shared curve evaluator (cubic-Hermite position + slerp rotation +
        // starvation glide). Returns the bracketing-start velocities for the
        // animation hint below.
        let Some((out_world, out_rot, lv, av)) = sample_curve(buf, render_t) else {
            continue;
        };

        // Seat the precise f64 physics `Position`; the f32 render `Transform`
        // write is SANCTIONED here (proxy interpolation, render frame) — it is
        // the grid-absolute projection (cell-relative — identical to absolute
        // while cells stay 0; once recentering is enabled this must subtract the
        // body's cell origin).
        tf.translation = out_world.0.as_vec3();
        tf.rotation = out_rot;
        if let Some(mut p) = pos {
            p.0 = out_world.0;
        }
        // Keep the native orientation consistent with the interpolated pose.
        // Avian 0.8 stores rotations as f32 and positions as f64.
        if let Some(mut r) = rot {
            r.0 = out_rot;
        }

        // Deliver the authoritative chassis velocity for LOCAL wheel animation.
        // This is the "sync the motion, derive the animation" boundary: we stamp
        // the host's replicated velocity onto a read-only hint that the wheel-spin
        // model reads — we do NOT write avian `LinearVelocity`, because a velocity
        // on a kinematic body would make it glide between snapshots (the very drift
        // `force_kinematic_proxies` zeros away). `lv`/`av` are the bracketing-start
        // sample's velocities from `sample_curve` (changes at the 20 Hz snapshot
        // rate — plenty for animation).
        let hint = lunco_core_session::ReplicatedChassisMotion { lin: lv, ang: av };
        match motion {
            Some(mut m) => *m = hint,
            None => {
                commands.entity(e).try_insert(hint);
            }
        }
    }
}

/// Client (FixedUpdate): drive each kinematic replicated proxy that has a
/// `RigidBody` **through the solver** by setting its `LinearVelocity` /
/// `AngularVelocity` toward the shared interpolation curve, instead of teleporting
/// its `Transform` each frame. This is the core of Step 1 (predict-and-smooth; design in git history):
///
/// * The proxy stays `RigidBody::Kinematic` (pinned by `force_kinematic_proxies`),
///   so the host stays authoritative — but now it carries a *real velocity* the
///   solver knows about. A locally-predicted body (your owned rover, a
///   `PredictedDynamic` prop) that rams it gets pushed crisply in the same step,
///   instead of interpenetrating and being shoved out by overlap-recovery alone
///   (the source of the contact buzz). Confirmed by the Step 1.1 avian probe.
/// * Each tick the velocity is recomputed toward the curve (closed loop), so error
///   cannot accumulate beyond one step — no balloon drift, and a resting body's
///   curve is flat ⇒ `v ≈ 0` ⇒ it sits still (no settled-rover blink).
///
/// Advances the shared [`ProxyPlaybackClock`] once here (its single advance site);
/// `interpolate_proxies` reads the same instant. Target pose is sampled one tick
/// **ahead** (`render_t` plus one tick) so that `v = (target − pos)/h` lands the
/// body on the curve after avian integrates this tick. Teleports instead of
/// commanding velocity when the clock snapped (first sample / large desync) or the
/// body is more than [`PROXY_SNAP_DIST`] off its current curve point — a one-tick
/// velocity to close a big gap would be a contact-disrupting kick.
pub fn drive_kinematic_proxies(
    role: Res<lunco_core_session::NetworkRole>,
    // Host-loss quiescence: with no authoritative snapshots arriving, driving
    // proxies off the starved curve would dead-reckon them off into space (the
    // disconnected cosim ball launched to ~-195 km). Stop driving when not
    // connected; `force_kinematic_proxies` freezes them (kinematic + zero vel).
    status: Res<lunco_core_session::NetStatus>,
    registry: Res<lunco_api::registry::ApiEntityRegistry>,
    buffers: Res<InterpBuffers>,
    mut clock: ResMut<ProxyPlaybackClock>,
    timeline: Res<lunco_core_runtime::SimulationTimeline>,
    fixed: Res<Time<Fixed>>,
    // Excluded: locally-simulated bodies (owned rover, predicted props) run their
    // own Dynamic step + reconcile, not curve-following.
    q_local_sim: Query<
        (),
        Or<(
            With<lunco_core_session::OwnedLocally>,
            With<lunco_core_session::PredictedDynamic>,
        )>,
    >,
    mut q: Query<
        (
            &mut Position,
            &mut Rotation,
            &mut LinearVelocity,
            &mut AngularVelocity,
            Option<&mut lunco_core_session::ReplicatedChassisMotion>,
        ),
        With<RigidBody>,
    >,
    mut commands: Commands,
) {
    if !matches!(*role, lunco_core_session::NetworkRole::Client) {
        return;
    }
    if !status.connected {
        return; // host lost — freeze (see `force_kinematic_proxies`), don't dead-reckon
    }
    // Advance the shared clock once per fixed tick (its only advance site).
    let newest_gen = buffers
        .0
        .values()
        .filter_map(|b| b.back())
        .map(|s| s.gen_t)
        .fold(f64::NEG_INFINITY, f64::max);
    let previous_t = clock.t;
    let Some((render_t, snapped)) = advance_playback_clock(
        &mut clock,
        newest_gen,
        fixed.elapsed_secs_f64(),
        timeline.secs_per_tick(),
    ) else {
        return; // no samples yet
    };
    // The feed-forward velocity carries a body along its curve as the render
    // instant advances. While the instant stands still the curve point does too.
    let advancing = snapped || render_t > previous_t;
    for (gid, buf) in buffers.0.iter() {
        if buf.is_empty() {
            continue;
        }
        let Some(e) = registry.resolve(&lunco_core::GlobalEntityId::from_raw(*gid)) else {
            continue;
        };
        if q_local_sim.contains(e) {
            continue;
        }
        let Ok((mut pos, mut rot, mut lin, mut ang, motion)) = q.get_mut(e) else {
            continue; // not a RigidBody proxy (e.g. visual-only — handled by interpolate)
        };
        // Where the curve says this body is right now, plus its feed-forward
        // velocity (`lv`/`av` = the host's authoritative chassis velocity).
        let Some((here, here_rot, lv, av)) = sample_curve(buf, render_t) else {
            continue;
        };

        // avian `Position` is grid-absolute — same frame as the curve's `GridPos`.
        let off = (pos.0 - here.0).length();
        if snapped || off > PROXY_SNAP_DIST {
            // Teleport: seat pose, kill velocity. Covers first sight / long stall /
            // authoritative discontinuity — closing this gap with one tick of
            // velocity would be a violent kick into anything in contact.
            pos.0 = here.0;
            rot.0 = here_rot;
            lin.0 = Vec3::ZERO;
            ang.0 = Vec3::ZERO;
        } else {
            // Feed-forward curve velocity + soft position correction over TAU (NOT
            // deadbeat: the old `(target−pos)/h` commanded ~50 m/s → jitter +
            // contact tunnelling). The body moves at the host's real chassis speed
            // and the small residual error eases in.
            let mut corr = (here.0 - pos.0) / PROXY_CORRECT_TAU;
            let cl = corr.length();
            if cl > PROXY_CORRECT_MAX {
                corr *= PROXY_CORRECT_MAX / cl;
            }
            let mut v = if advancing { lv + corr } else { corr };
            let vl = v.length();
            if vl > PROXY_MAX_SPEED {
                v *= PROXY_MAX_SPEED / vl; // backstop a diverging authoritative body
            }
            lin.0 = v.as_vec3();
            let track = ang_vel_to_track(rot.0, here_rot, PROXY_CORRECT_TAU);
            ang.0 = if advancing { av + track } else { track }.as_vec3();
        }

        // Animation hint = authoritative chassis velocity (moved here from
        // `interpolate_proxies`, which no longer touches RigidBody proxies).
        let hint = lunco_core_session::ReplicatedChassisMotion { lin: lv, ang: av };
        match motion {
            Some(mut m) => *m = hint,
            None => {
                commands.entity(e).try_insert(hint);
            }
        }
    }
}

/// Client, while the transport has stopped an admitted scene: no fixed tick
/// drives the proxies, so seat each kinematic proxy on the newest pose the host
/// sent. The host gathers a snapshot when it stops, so that pose is where its
/// body came to rest. A running playback clock moves its render instant to the
/// same sample and stays there after a resume until it reaches it, so no proxy
/// steps back. A client that joined a stopped host has no running clock yet:
/// its first fixed tick starts the clock from the samples it holds.
///
/// A scene that is still being prepared is stopped too, and keeps its authored
/// poses: its initialization samples them, and a proxy that moved under it
/// would supersede every solve.
fn settle_proxies_while_stopped(
    registry: Res<lunco_api::registry::ApiEntityRegistry>,
    buffers: Res<InterpBuffers>,
    progress: Res<lunco_core_runtime::SimulationProgress>,
    mut clock: ResMut<ProxyPlaybackClock>,
    q_local_sim: Query<
        (),
        Or<(
            With<lunco_core_session::OwnedLocally>,
            With<lunco_core_session::PredictedDynamic>,
        )>,
    >,
    mut q: Query<
        (
            &mut Position,
            &mut Rotation,
            &mut LinearVelocity,
            &mut AngularVelocity,
        ),
        With<RigidBody>,
    >,
) {
    if progress.is_held() {
        return;
    }
    let mut newest = clock.t;
    for (gid, buf) in buffers.0.iter() {
        let Some(last) = buf.back() else {
            continue;
        };
        newest = newest.max(last.gen_t);
        let Some(e) = registry.resolve(&lunco_core::GlobalEntityId::from_raw(*gid)) else {
            continue;
        };
        if q_local_sim.contains(e) {
            continue;
        }
        let Ok((mut pos, mut rot, mut lin, mut ang)) = q.get_mut(e) else {
            continue;
        };
        if pos.0 != last.pos_world.0 {
            pos.0 = last.pos_world.0;
        }
        if rot.0 != last.rot {
            rot.0 = last.rot;
        }
        if lin.0 != Vec3::ZERO {
            lin.0 = Vec3::ZERO;
        }
        if ang.0 != Vec3::ZERO {
            ang.0 = Vec3::ZERO;
        }
    }
    if clock.init && newest > clock.t {
        clock.t = newest;
    }
}

/// Client predict-own classifier: keep the [`lunco_core_session::OwnedLocally`] marker
/// in sync with the authoritative ownership table. This is the **single** place
/// that decides which replicated body this peer predicts locally (the rover it
/// possesses) versus interpolates as a remote proxy — every other predict-own
/// seam just reads the marker.
///
/// Client-only: on host/standalone every body is simulated authoritatively, so
/// no per-body marker is wanted (and `reg` would mark the host's *own* rovers,
/// not remote-owned ones — wrong meaning there). Ownership flips here (steal /
/// release) flow to all seams at once: losing the marker re-pins the body
/// `Kinematic` + re-interpolates it next frame; gaining it flips it `Dynamic`.
/// TEST TOGGLE (`LUNCO_NO_PREDICT=1`): disable local physics-prediction of the
/// owned rover, so it follows the host authoritatively like every other body
/// (kinematic proxy via `drive_kinematic_proxies`). Used to validate the
/// "visual-prediction" direction before building the render-lead: if the wobble +
/// bad body-interactions vanish in follow mode, physics-prediction was the cause.
/// Read once (env is process-static).
fn no_local_predict() -> bool {
    use std::sync::OnceLock;
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| std::env::var("LUNCO_NO_PREDICT").as_deref() == Ok("1"))
}

/// Live-tunable settings for VISUAL PREDICTION (the owned rover follows the host
/// authoritatively for PHYSICS — no wobble, correct contacts — while
/// `lead_owned_rover_render` leads its RENDERED pose so it feels responsive at any
/// ping; see `project_predict_own_oscillation_cadence`). A resource, not consts, so
/// it can be tuned LIVE via the `SetVisualLead` command (no rebuild). Env vars seed
/// the defaults: `LUNCO_VISUAL_PREDICT=1` → `enabled`, `LUNCO_SIM_LATENCY_MS` →
/// `lead_secs` (the display lag to hide; in production this tracks measured RTT).
#[derive(Resource, Clone, Debug)]
pub struct VisualLeadSettings {
    /// Master: visual-prediction on (follow-authority physics + render-lead).
    pub enabled: bool,
    /// Yaw lead rate — rad/s at full steer.
    pub yaw_rate: f32,
    /// Forward lead speed — m/s at full throttle.
    pub speed: f32,
    /// Lead time (s): how far ahead of authority to lead the visual. 0 disables.
    pub lead_secs: f32,
}

impl Default for VisualLeadSettings {
    fn default() -> Self {
        let enabled = std::env::var("LUNCO_VISUAL_PREDICT").as_deref() == Ok("1");
        let lead_secs = std::env::var("LUNCO_SIM_LATENCY_MS")
            .ok()
            .and_then(|s| s.parse::<f32>().ok())
            .unwrap_or(0.0)
            / 1000.0;
        // Gentle defaults — the lead is SMOOTHED (eased) so it never leaps; tune up
        // via `SetVisualLead` to taste.
        Self {
            enabled,
            yaw_rate: 0.5,
            speed: 4.0,
            lead_secs,
        }
    }
}

/// Per-gid SMOOTHED render-lead offset `(yaw_rad, forward_m)` — eased toward the
/// input-driven target each frame so the visual never leaps/snaps when you
/// tap/release throttle or steer (the abrupt-jump artifact of the first version:
/// a 300 ms lead applied instantly is ~1.8 m + ~12° in one frame). Client-only,
/// presentational.
#[derive(Resource, Default)]
struct VisualLeadState(std::collections::HashMap<u64, (f32, f32)>);

/// Live-tune [`VisualLeadSettings`] (all fields optional → set only what you pass):
/// `SetVisualLead {enabled?, yaw_rate?, speed?, lead_secs?}`. Lets you A/B the
/// render-lead strength while driving, no rebuild.
#[Command(default, window)]
pub struct SetVisualLead {
    #[serde(default)]
    #[reflect(default)]
    pub enabled: Option<bool>,
    #[serde(default)]
    #[reflect(default)]
    pub yaw_rate: Option<f32>,
    #[serde(default)]
    #[reflect(default)]
    pub speed: Option<f32>,
    #[serde(default)]
    #[reflect(default)]
    pub lead_secs: Option<f32>,
}

/// Observer for [`SetVisualLead`] — apply the passed fields to the live resource.
#[on_command(SetVisualLead)]
pub fn on_set_visual_lead(trigger: On<SetVisualLead>, mut s: ResMut<VisualLeadSettings>) {
    if let Some(v) = cmd.enabled {
        s.enabled = v;
    }
    if let Some(v) = cmd.yaw_rate {
        s.yaw_rate = v;
    }
    if let Some(v) = cmd.speed {
        s.speed = v;
    }
    if let Some(v) = cmd.lead_secs {
        s.lead_secs = v;
    }
    info!(
        "[visual-lead] enabled={} yaw_rate={:.2} speed={:.2} lead_secs={:.3}",
        s.enabled, s.yaw_rate, s.speed, s.lead_secs
    );
}

/// A predicted body slower than this (m/s, rad/s) counts as resting. Followed as
/// a proxy instead, a body this slow trails the host by less than the speed
/// times the playback delay: 2 cm.
const REST_LINEAR_SPEED: f64 = 0.1;
const REST_ANGULAR_SPEED: f64 = 0.1;

/// A proxy the host moves faster than this (m/s, rad/s) is under way again.
/// Above the resting speeds, so a body near them does not change mode back and
/// forth.
const RESUME_LINEAR_SPEED: f64 = 0.3;
const RESUME_ANGULAR_SPEED: f64 = 0.3;

/// Whether a body with this linear and angular speed (m/s, rad/s) rests.
fn resting(motion: (f64, f64)) -> bool {
    motion.0 <= REST_LINEAR_SPEED && motion.1 <= REST_ANGULAR_SPEED
}

/// Whether a held control is driving a body somewhere. A predicted body is
/// judged by its own motion. A proxy's own motion is the playback's, so it is
/// judged by the host's.
fn under_way(predicted: bool, own: (f64, f64), host: Option<(f64, f64)>) -> bool {
    if predicted {
        !resting(own)
    } else {
        host.is_some_and(|(linear, angular)| {
            linear > RESUME_LINEAR_SPEED || angular > RESUME_ANGULAR_SPEED
        })
    }
}

pub fn maintain_owned_locally(
    role: Res<lunco_core_session::NetworkRole>,
    local: Res<lunco_core_session::LocalSession>,
    reg: Res<lunco_core_session::SessionRegistry>,
    // Prediction membership is **computability**, not ownership (Phase A;
    // design in git history): predict the owned rover only while THIS peer is
    // actively driving it. A possessed-but-idle rover is dominated by external
    // forces (another rover pushing it, cosim) the client can't reproduce, so it
    // must interpolate as a normal proxy — else it free-runs local physics with no
    // working correction ("pushed without contact").
    tick: Res<lunco_core_runtime::SimTick>,
    mut input_log: ResMut<lunco_core_session::OwnedInputLog>,
    holds: Res<lunco_cosim_core::PortHolds>,
    // Freshest authoritative snapshot per gid — the seed for a newly-promoted
    // predicted body (see the promote arm). The deterministic replay contract means
    // aligning the prediction's START to authority makes
    // its trajectory track the host instead of running a constant INTERP_DELAY
    // behind (the offset the reconcile keeps chasing → the drive-fighting wobble).
    buffers: Res<InterpBuffers>,
    lead: Res<VisualLeadSettings>,
    mut commands: Commands,
    q: Query<
        (
            Entity,
            &lunco_core::GlobalEntityId,
            Has<lunco_core_session::OwnedLocally>,
            Has<lunco_core::SimulationObjectPaused>,
            Option<&LinearVelocity>,
            Option<&AngularVelocity>,
        ),
        // Skip articulated wheels: they are never owned in the registry (only the
        // chassis gid is claimed), so this system would strip the `OwnedLocally`
        // that `propagate_owned_to_links` mirrors onto an owned rover's wheels.
        (
            With<lunco_core_session::NetReplicate>,
            Without<lunco_core_session::ArticulatedLink>,
        ),
    >,
) {
    if !matches!(*role, lunco_core_session::NetworkRole::Client) {
        return;
    }
    for (e, gid, has_marker, paused, lin, ang) in q.iter() {
        // Owned AND actively driven within the grace window. Grace gives
        // hysteresis so a brief gap between key taps doesn't flip the body
        // Kinematic↔Dynamic; when it does lapse the body cleanly returns to
        // interpolation (`force_kinematic_proxies` re-pins it).
        let owns = reg.owns(local.0, gid.get());
        // A control level this peer still holds drives the body on every tick,
        // whether or not a new input frame was written, so the grace window
        // starts when the last level is released or the body comes to rest. A
        // resting body with a held brake then follows the host again, which
        // seats it exactly where the host has it.
        let own = (
            lin.map_or(0.0, |v| f64::from(v.0.length())),
            ang.map_or(0.0, |w| f64::from(w.0.length())),
        );
        let host = buffers
            .0
            .get(&gid.get())
            .and_then(|buffer| buffer.back())
            .map(|sample| (sample.lv.length(), sample.av.length()));
        if owns
            && under_way(has_marker, own, host)
            && holds.holds_control_above(e, lunco_core_session::PREDICTION_INPUT_ACTIVITY_EPS)
            && let Some(log) = input_log.0.get_mut(&gid.get())
            && log.last_active_tick != 0
        {
            log.last_active_tick = tick.0;
        }
        let last_active = input_log
            .0
            .get(&gid.get())
            .map_or(0, |l| l.last_active_tick);
        // `no_local_predict()` / `visual_predict()` force follow-authority mode:
        // never promote to a local `Dynamic` step (the wobble source) — the rover
        // stays a kinematic proxy. In `visual_predict` the render-lead adds back
        // responsiveness on the presentation layer only.
        let mine = simulates_owned(owns, paused, last_active, tick.0, &lead);
        match (mine, has_marker) {
            (true, false) => {
                // Gaining ownership: mark it AND restore `Dynamic`. The marker
                // only *excludes* the body from `force_kinematic_proxies`; it
                // does NOT un-pin a body that was already forced `Kinematic`
                // (the common case: a replicated proxy is pinned for many frames
                // before this peer possesses it). Without this insert the rover
                // stays `Kinematic`, mobility's per-chassis guard skips it, and
                // predict-own is inert. Losing ownership needs no counterpart —
                // `force_kinematic_proxies` re-pins `Kinematic` + zeros velocity.
                info!(
                    "[predict] promote owned rover gid={} -> Dynamic (last_active={}, now={})",
                    gid.get(),
                    last_active,
                    tick.0
                );
                // This runs between fixed steps: the next one simulates it.
                start_simulating(&mut commands, e, lunco_core_runtime::SimTick(tick.0 + 1));
            }
            (false, true) => {
                info!(
                    "[predict] demote owned rover gid={} (idle/released)",
                    gid.get()
                );
                commands
                    .entity(e)
                    .remove::<lunco_core_session::OwnedLocally>();
            }
            _ => {}
        }
    }
}

/// Client-only: leave the judgement of crashes and broken joints to the host.
pub fn bind_structural_judgement(
    role: Res<lunco_core_session::NetworkRole>,
    mut judges: ResMut<lunco_physics::JudgesStructure>,
) {
    judges.set_if_neq(lunco_physics::JudgesStructure(!matches!(
        *role,
        lunco_core_session::NetworkRole::Client
    )));
}

/// Client-only: show the systems the host has paused as paused here
/// ([`crate::session::HostPausedSystems`]).
///
/// Each member takes the host's [`lunco_core::SimulationObjectPaused`], which
/// stops its models and keeps this client from simulating it. Its joints and
/// colliders are disabled as on the host. Its bodies stay enabled, because they
/// still follow the host's snapshots to the pose it stopped them in. A pause
/// lasts until the object is retired, so there is nothing to undo. A member
/// this client has not spawned yet is taken in the frame it appears.
pub fn mirror_host_pauses(
    role: Res<lunco_core_session::NetworkRole>,
    paused: Res<crate::session::HostPausedSystems>,
    registry: Res<lunco_api::registry::ApiEntityRegistry>,
    q_running: Query<Has<RigidBody>, Without<lunco_core::SimulationObjectPaused>>,
    q_joints: Query<(Entity, &lunco_physics::PhysicsJointLink)>,
    q_colliders: Query<
        (Entity, Option<&avian3d::prelude::ColliderOf>),
        With<avian3d::prelude::Collider>,
    >,
    mut commands: Commands,
) {
    if paused.0.is_empty() || !matches!(*role, lunco_core_session::NetworkRole::Client) {
        return;
    }
    for system in &paused.0 {
        let mut bodies = Vec::new();
        for gid in &system.members {
            let Some(member) = registry.resolve(&lunco_core::GlobalEntityId::from_raw(*gid)) else {
                continue;
            };
            let Ok(is_body) = q_running.get(member) else {
                continue; // already shown as paused
            };
            commands
                .entity(member)
                .try_insert(lunco_core::SimulationObjectPaused {
                    condition: system.condition.clone(),
                    detail: system.detail.clone(),
                });
            if is_body {
                bodies.push(member);
            }
        }
        if !bodies.is_empty() {
            info!(
                "[predict] the host paused {} bodies: {}: {}",
                bodies.len(),
                system.condition,
                system.detail
            );
            lunco_physics::pause_physics_connections(
                &bodies,
                &q_joints,
                &q_colliders,
                &mut commands,
            );
        }
    }
}

/// Client-only: break the joints that broke on the host
/// ([`crate::session::HostBrokenJoints`]). A broken joint stays broken, so there
/// is nothing to undo. A joint this client has not spawned yet is broken in the
/// frame it appears.
pub fn mirror_host_broken_joints(
    role: Res<lunco_core_session::NetworkRole>,
    broken: Res<crate::session::HostBrokenJoints>,
    registry: Res<lunco_api::registry::ApiEntityRegistry>,
    q_whole: Query<
        (),
        (
            With<lunco_physics::PhysicsJointLink>,
            Without<lunco_physics::JointBroken>,
        ),
    >,
    mut commands: Commands,
) {
    if !matches!(*role, lunco_core_session::NetworkRole::Client) {
        return;
    }
    for gid in &broken.0 {
        let Some(joint) = registry
            .resolve(&lunco_core::GlobalEntityId::from_raw(*gid))
            .filter(|joint| q_whole.contains(*joint))
        else {
            continue;
        };
        info!("[predict] joint {gid} broke on the host");
        lunco_physics::break_joint(joint, &mut commands);
    }
}

/// Whether this client simulates a body ahead of the host at tick `now`: it owns
/// the body, drove it within the grace window, the host has not paused it, and
/// local prediction is on.
fn simulates_owned(
    owns: bool,
    paused: bool,
    last_active: u64,
    now: u64,
    lead: &VisualLeadSettings,
) -> bool {
    !paused
        && predicts_locally(owns, last_active, now, PREDICT_GRACE_TICKS)
        && !no_local_predict()
        && !lead.enabled
}

/// Hand a body to this client's solver, starting from the host's newest state
/// instead of the delayed pose the proxy rendered. `first_step` is the tick of
/// the first fixed step that simulates it here. The seat is deferred through
/// a world closure so it lands after the `Dynamic` flip; `Position` and
/// `Rotation` are the physics truth the bridge syncs to `Transform`.
fn start_simulating(
    commands: &mut Commands,
    body: Entity,
    first_step: lunco_core_runtime::SimTick,
) {
    commands
        .entity(body)
        .try_insert((lunco_core_session::OwnedLocally, RigidBody::Dynamic));
    commands.queue(move |world: &mut World| seat_on_newest_snapshot(world, body, first_step));
}

/// Client-only: start simulating a vehicle in the fixed step that commits an
/// active input for it.
///
/// The host commits a client's input in one fixed step and its drivetrain
/// answers in the next. The client's copy answers on the same step only when
/// the vehicle is already a simulated body in the step that commits the input:
/// the wires into its model are live, its links are dynamic, and the solver has
/// their contacts by the step that first applies force.
/// [`maintain_owned_locally`] runs once per rendered frame, after that step.
pub fn simulate_on_committed_control(
    committed: On<lunco_core_session::PortControlCommitted>,
    role: Res<lunco_core_session::NetworkRole>,
    local: Res<lunco_core_session::LocalSession>,
    reg: Res<lunco_core_session::SessionRegistry>,
    tick: Res<lunco_core_runtime::SimTick>,
    input_log: Res<lunco_core_session::OwnedInputLog>,
    lead: Res<VisualLeadSettings>,
    q_roots: Query<
        (
            &lunco_core::GlobalEntityId,
            Has<lunco_core_session::OwnedLocally>,
            Has<lunco_core::SimulationObjectPaused>,
        ),
        (
            With<lunco_core_session::NetReplicate>,
            Without<lunco_core_session::ArticulatedLink>,
        ),
    >,
    q_vehicles: Query<(), With<lunco_core_session::ArticulatedVehicle>>,
    q_links: Query<
        (Entity, Has<lunco_core_session::OwnedLocally>),
        With<lunco_core_session::ArticulatedLink>,
    >,
    q_parents: Query<&ChildOf>,
    mut commands: Commands,
) {
    if !matches!(*role, lunco_core_session::NetworkRole::Client) {
        return;
    }
    let root = committed.event().target;
    let Ok((gid, simulated, paused)) = q_roots.get(root) else {
        return;
    };
    let last_active = input_log
        .0
        .get(&gid.get())
        .map_or(0, |log| log.last_active_tick);
    if simulated
        || !simulates_owned(
            reg.owns(local.0, gid.get()),
            paused,
            last_active,
            tick.0,
            &lead,
        )
    {
        return;
    }
    info!(
        "[predict] promote owned rover gid={} -> Dynamic at its input (tick {})",
        gid.get(),
        tick.0
    );
    for (link, simulated) in &q_links {
        let vehicle = q_parents
            .iter_ancestors(link)
            .find(|ancestor| q_vehicles.contains(*ancestor));
        if !simulated && vehicle == Some(root) {
            commands
                .entity(link)
                .try_insert((lunco_core_session::OwnedLocally, RigidBody::Dynamic));
        }
    }
    start_simulating(&mut commands, root, *tick);
}

/// A joint this client keeps out of its solver because it simulates neither of
/// the joint's bodies.
#[derive(Component, Debug, Clone, Copy, Default)]
pub struct FollowedJoint;

/// Client-only: keep a joint out of the solver while this client simulates
/// neither of its bodies.
///
/// The bodies of a followed vehicle are kinematic and take their poses from the
/// host's snapshots, where the host has already solved the joints between them.
/// The solver gives two kinematic bodies their own masses, so a joint solved
/// again here moves both off those poses: a suspension spring extends to its
/// unloaded length.
///
/// A joint another owner keeps disabled is left to that owner. A joint that
/// owner enables while its bodies are still followed is taken on the next step.
/// [`solve_joints_of_simulated_body`] gives the joint back.
pub fn hold_followed_joints(
    q_joints: Query<(Entity, &lunco_physics::PhysicsJointLink), Without<JointDisabled>>,
    q_bodies: Query<&RigidBody>,
    mut commands: Commands,
) {
    for (joint, link) in &q_joints {
        let modes = [link.body0, link.body1].map(|body| q_bodies.get(body).ok());
        let simulated = modes
            .iter()
            .any(|mode| mode.is_some_and(RigidBody::is_dynamic));
        let followed = modes
            .iter()
            .any(|mode| mode.is_some_and(RigidBody::is_kinematic));
        if followed && !simulated {
            commands
                .entity(joint)
                .try_insert((JointDisabled, FollowedJoint));
        }
    }
}

/// Give a body's joints back to the solver when the body becomes dynamic.
///
/// It runs with the change itself, so a vehicle taken over in a fixed step has
/// its joints enabled for that step's actuators and solver
/// ([`simulate_on_committed_control`]). A joint a physics owner also holds
/// stays disabled for that owner ([`lunco_physics::JointHeldByPhysics`]).
pub fn solve_joints_of_simulated_body(
    inserted: On<Insert<RigidBody>>,
    q_bodies: Query<&RigidBody>,
    q_joints: Query<(Entity, &lunco_physics::PhysicsJointLink), With<FollowedJoint>>,
    q_held: Query<(), lunco_physics::JointHeldByPhysics>,
    mut commands: Commands,
) {
    let body = inserted.entity;
    if !q_bodies.get(body).is_ok_and(RigidBody::is_dynamic) {
        return;
    }
    for (joint, link) in &q_joints {
        if link.body0 != body && link.body1 != body {
            continue;
        }
        let mut joint_commands = commands.entity(joint);
        joint_commands.try_remove::<FollowedJoint>();
        if !q_held.contains(joint) {
            joint_commands.try_remove::<JointDisabled>();
        }
    }
}

/// How far ahead of this client's simulation time the host is when it takes
/// one of this client's inputs, in seconds: the host time of the state its
/// first step with the input started from, minus the time of the step in which
/// this client committed the input. It covers the way to the host and the
/// difference between the two clocks. [`reconcile_owned_prediction`] measures
/// it from each acknowledged input and [`seat_on_newest_snapshot`] reads it.
///
/// The newest measurement stands for the next input: the host keeps this
/// client's spacing between inputs
/// ([`BufferedClientInputs::due`](lunco_core_session::BufferedClientInputs::due)),
/// so it takes the next one as far ahead as the last, unless that one arrives
/// later still.
#[derive(Resource, Default)]
pub struct InputLead {
    newest: Option<f64>,
}

impl InputLead {
    fn observe(&mut self, secs: f64) {
        self.newest = Some(secs);
    }

    /// `None` until the host has acknowledged an input.
    fn secs(&self) -> Option<f64> {
        self.newest
    }
}

/// A sample's pose after `secs` more of its own motion: the centre of mass
/// keeps the linear velocity and the body turns about it at the angular
/// velocity. `com` is the centre of mass in the body's frame.
fn advanced_pose(sample: &InterpSample, com: Vec3, secs: f64) -> (DVec3, Quat) {
    let turn = Quat::from_scaled_axis((sample.av * secs).as_vec3());
    let arm = sample.rot * com;
    let centre = sample.pos_world.0 + arm.as_dvec3() + sample.lv * secs;
    (
        centre - (turn * arm).as_dvec3(),
        (turn * sample.rot).normalize(),
    )
}

/// Seconds between a body's two newest snapshots up to which the change of
/// its velocity counts as its present acceleration (three snapshot periods at
/// the default rate).
const SEAT_ACCELERATION_WINDOW: f64 = 0.15;

/// Acceleration (m/s²) above which a velocity change between two snapshots is
/// an impact and not a motion that continues.
const SEAT_STEADY_ACCELERATION_MAX: f64 = 10.0;

/// A body's acceleration along its direction of travel, from its two newest
/// snapshots. [`crosswise_acceleration`] is the rest. Zero without two snapshots inside [`SEAT_ACCELERATION_WINDOW`] and
/// above [`SEAT_STEADY_ACCELERATION_MAX`].
fn travel_acceleration(buffer: &VecDeque<InterpSample>) -> DVec3 {
    let mut newest = buffer.iter().rev();
    let (Some(new), Some(old)) = (newest.next(), newest.next()) else {
        return DVec3::ZERO;
    };
    let between = new.gen_t - old.gen_t;
    if !(between > 0.0 && between <= SEAT_ACCELERATION_WINDOW) {
        return DVec3::ZERO;
    }
    let along = new.lv.normalize_or_zero();
    let rate = (new.lv - old.lv).dot(along) / between;
    if rate.abs() > SEAT_STEADY_ACCELERATION_MAX {
        return DVec3::ZERO;
    }
    along * rate
}

/// A body's acceleration across its direction of travel, as far as its last two
/// snapshot intervals agree on it: a vehicle that follows a curve or drives over
/// a crest keeps turning its velocity, while a suspension that bounces reverses
/// it. Zero without three snapshots, each inside [`SEAT_ACCELERATION_WINDOW`]
/// of the next, and above [`SEAT_STEADY_ACCELERATION_MAX`].
fn crosswise_acceleration(buffer: &VecDeque<InterpSample>) -> DVec3 {
    let mut newest = buffer.iter().rev();
    let (Some(new), Some(old), Some(older)) = (newest.next(), newest.next(), newest.next()) else {
        return DVec3::ZERO;
    };
    let along = new.lv.normalize_or_zero();
    let across = |to: &InterpSample, from: &InterpSample| {
        let between = to.gen_t - from.gen_t;
        (between > 0.0 && between <= SEAT_ACCELERATION_WINDOW).then(|| {
            let acceleration = (to.lv - from.lv) / between;
            acceleration - along * acceleration.dot(along)
        })
    };
    let (Some(last), Some(before)) = (across(new, old), across(old, older)) else {
        return DVec3::ZERO;
    };
    let size = last.length();
    if size > SEAT_STEADY_ACCELERATION_MAX {
        return DVec3::ZERO;
    }
    let direction = last.normalize_or_zero();
    direction * before.dot(direction).clamp(0.0, size)
}

/// Seat a vehicle this client starts to simulate, its root and every link, on
/// the state the host will have when it takes the input that `first_step`
/// integrates here.
///
/// A body with a snapshot of its own takes that pose and velocity, advanced
/// along its own motion from the snapshot's time to that state's time: the
/// snapshot's age plus the measured [`InputLead`], at most
/// [`INTERP_MAX_EXTRAPOLATION`]. A vehicle at rest is seated where it is. One
/// that rolls would otherwise start behind the host by its speed times that
/// time. Every body also takes the root's [`travel_acceleration`] over that
/// time, so a vehicle that speeds up or slows down starts at the host's speed,
/// and its own [`crosswise_acceleration`], so one on a curve or a crest starts
/// in the host's direction. Before the first measurement a body takes its snapshot as sent. A
/// link the host does not replicate (a vehicle wheel) keeps its place on the
/// nearest body above it that was seated and moves with it. A wheel turns about
/// its axle at the rate the host reports ([`crate::wheel_spin`]). The vehicle then starts its local
/// simulation in the host's configuration: suspension travel, steer angle,
/// link velocities and wheel roll included. Its earlier predicted states are
/// dropped.
fn seat_on_newest_snapshot(
    world: &mut World,
    root: Entity,
    first_step: lunco_core_runtime::SimTick,
) {
    struct Seat {
        from: (DVec3, Quat),
        /// Angular velocity the body had as a follower.
        from_av: DVec3,
        to: (DVec3, Quat),
        lv: DVec3,
        av: DVec3,
    }
    let vehicle_of = |world: &World, link: Entity| {
        let mut depth = 0;
        let mut cursor = link;
        while let Some(parent) = world.get::<ChildOf>(cursor).map(ChildOf::parent) {
            depth += 1;
            if world
                .get::<lunco_core_session::ArticulatedVehicle>(parent)
                .is_some()
            {
                return Some((parent, depth));
            }
            cursor = parent;
        }
        None
    };
    // The root, then its links from the root outwards: a carried link reads the
    // body above it after that body was seated.
    let mut links = world.query_filtered::<Entity, With<lunco_core_session::ArticulatedLink>>();
    let mut bodies: Vec<(usize, Entity)> = links
        .iter(world)
        .filter_map(|link| {
            vehicle_of(world, link)
                .filter(|(vehicle, _)| *vehicle == root)
                .map(|(_, depth)| (depth, link))
        })
        .collect();
    bodies.push((0, root));
    bodies.sort_unstable_by_key(|(depth, body)| (*depth, body.to_bits()));

    // The host time of the state the first step here starts from.
    let starts_from = world.resource::<InputLead>().secs().map(|lead| {
        world
            .resource::<lunco_core_runtime::SimulationTimeline>()
            .seconds_at(first_step)
            + lead
    });
    // The vehicle speeds up or slows down as one body.
    let acceleration = world
        .get::<lunco_core::GlobalEntityId>(root)
        .and_then(|gid| world.resource::<InterpBuffers>().0.get(&gid.get()))
        .map_or(DVec3::ZERO, travel_acceleration);
    let mut seated: HashMap<Entity, Seat> = HashMap::new();
    for (_, body) in bodies {
        let (Some(position), Some(rotation), Some(com), Some(from_av)) = (
            world.get::<Position>(body).map(|position| position.0),
            world.get::<Rotation>(body).map(|rotation| rotation.0),
            world.get::<ComputedCenterOfMass>(body).map(|com| com.0),
            world
                .get::<AngularVelocity>(body)
                .map(|angular| angular.0.as_dvec3()),
        ) else {
            continue;
        };
        let sample = world
            .get::<lunco_core::GlobalEntityId>(body)
            .and_then(|gid| world.resource::<InterpBuffers>().0.get(&gid.get()))
            .and_then(|buffer| buffer.back())
            .copied();
        let seat = if let Some(sample) = sample {
            let advance = starts_from.map_or(0.0, |starts_from| {
                (starts_from - sample.gen_t).clamp(0.0, INTERP_MAX_EXTRAPOLATION)
            });
            let (to, turned) = advanced_pose(&sample, com, advance);
            // The turn of its velocity is the body's own: a link on the ground
            // does not share the chassis' vertical motion.
            let acceleration = acceleration
                + world
                    .get::<lunco_core::GlobalEntityId>(body)
                    .and_then(|gid| world.resource::<InterpBuffers>().0.get(&gid.get()))
                    .map_or(DVec3::ZERO, crosswise_acceleration);
            Seat {
                from: (position, rotation),
                from_av,
                to: (to + acceleration * (0.5 * advance * advance), turned),
                lv: sample.lv + acceleration * advance,
                av: sample.av,
            }
        } else {
            let mut cursor = body;
            let carrier = loop {
                let Some(parent) = world.get::<ChildOf>(cursor).map(ChildOf::parent) else {
                    break None;
                };
                if let Some(carrier) = seated.get(&parent) {
                    break Some(carrier);
                }
                cursor = parent;
            };
            let Some(carrier) = carrier else {
                continue;
            };
            let turn = (carrier.to.1 * carrier.from.1.inverse()).normalize();
            let to = carrier.to.0 + turn.as_dquat() * (position - carrier.from.0);
            let turned = (turn * rotation).normalize();
            // A wheel turns about its axle as the host's does then. Any other
            // link keeps the turning it had relative to its carrier.
            let turning = world
                .get::<lunco_core_session::WheelAxle>(body)
                .zip(world.get::<lunco_core::GlobalEntityId>(body))
                .and_then(|(wheel, gid)| {
                    let rate = world
                        .resource::<crate::wheel_spin::WheelSpinBuffers>()
                        .ahead(gid.get(), starts_from, INTERP_MAX_EXTRAPOLATION)?;
                    Some(turned.as_dquat() * wheel.axle * rate)
                })
                .unwrap_or_else(|| turn.as_dquat() * (from_av - carrier.from_av));
            Seat {
                from: (position, rotation),
                from_av,
                to: (to, turned),
                lv: carrier.lv + carrier.av.cross(to - carrier.to.0),
                av: carrier.av + turning,
            }
        };
        let Ok(mut entity) = world.get_entity_mut(body) else {
            continue;
        };
        if let Some(mut position) = entity.get_mut::<Position>() {
            position.0 = seat.to.0;
        }
        if let Some(mut rotation) = entity.get_mut::<Rotation>() {
            rotation.0 = seat.to.1;
        }
        if let Some(mut linear) = entity.get_mut::<LinearVelocity>() {
            linear.0 = seat.lv.as_vec3();
        }
        if let Some(mut angular) = entity.get_mut::<AngularVelocity>() {
            angular.0 = seat.av.as_vec3();
        }
        seated.insert(body, seat);
    }
    // States this client predicted before the seat belong to another
    // trajectory: a snapshot that still acknowledges an earlier input is not
    // compared with them.
    if let Some(gid) = world
        .get::<lunco_core::GlobalEntityId>(root)
        .map(|gid| gid.get())
        && let Some(log) = world.resource_mut::<PredictedStateLog>().0.get_mut(&gid)
    {
        log.ring.clear();
    }
}

/// Client-only: hand an owned vehicle's local simulation down to its links.
///
/// A vehicle is an [`lunco_core_session::ArticulatedVehicle`] root and the
/// [`lunco_core_session::ArticulatedLink`] bodies jointed below it (suspension
/// sliders, knuckles, rockers, wheels). For a *remote* vehicle every one of them
/// is pose-forced. For the vehicle this client drives the root runs local
/// predicted physics (`maintain_owned_locally`), and every link must run the
/// **same** local physics (real joints, drive motors, tire contact): a link left
/// pose-forced drags the root along the host's delayed curve through its joint.
///
/// `OwnedLocally` is the marker every proxy seam keys off, so mirroring it onto
/// the links excludes them from the kinematic-proxy path
/// (`force_kinematic_proxies`' `Without<OwnedLocally>` + `drive_kinematic_proxies`'
/// `q_local_sim`) exactly like the root. Runs right after
/// `maintain_owned_locally`. A link finds its vehicle as its nearest
/// `ArticulatedVehicle` ancestor.
pub fn propagate_owned_to_links(
    role: Res<lunco_core_session::NetworkRole>,
    q_vehicles: Query<
        Has<lunco_core_session::OwnedLocally>,
        With<lunco_core_session::ArticulatedVehicle>,
    >,
    q_links: Query<
        (Entity, Has<lunco_core_session::OwnedLocally>),
        With<lunco_core_session::ArticulatedLink>,
    >,
    q_parents: Query<&ChildOf>,
    mut commands: Commands,
) {
    if !matches!(*role, lunco_core_session::NetworkRole::Client) {
        return;
    }
    for (e, has_marker) in q_links.iter() {
        let owned = q_parents
            .iter_ancestors(e)
            .find_map(|ancestor| q_vehicles.get(ancestor).ok())
            .unwrap_or(false);
        match (owned, has_marker) {
            (true, false) => {
                // The vehicle just became owned: claim the link for local
                // physics. Restore `Dynamic` too, because the link was pinned
                // `Kinematic` as a proxy (mirrors the root's restore in
                // `maintain_owned_locally`).
                commands
                    .entity(e)
                    .try_insert((lunco_core_session::OwnedLocally, RigidBody::Dynamic));
            }
            (false, true) => {
                // The vehicle was released: hand the link back to the proxy
                // path, which pins it `Kinematic` again.
                commands
                    .entity(e)
                    .remove::<lunco_core_session::OwnedLocally>();
            }
            _ => {}
        }
    }
}

/// VISUAL PREDICTION (client, `LUNCO_VISUAL_PREDICT=1`): lead the owned rover's
/// RENDERED pose ahead of its authoritative pose by ~RTT, from the local drive
/// input, so driving feels responsive at any ping while physics stays 100%
/// host-authoritative (no wobble, correct contacts). Runs in `Last` — after ALL
/// transform propagation (incl. big_space) — and offsets `GlobalTransform` (the
/// render truth) for the owned rover AND its whole visual assembly (chassis +
/// wheel/mesh children). Recomputed fresh each frame from the *current* input, so
/// nothing accumulates, the sim (`Transform`/`Position`) is never touched, and when
/// you stop steering the lead decays to zero — easing onto authority with no snap.
fn lead_owned_rover_render(
    role: Res<lunco_core_session::NetworkRole>,
    local: Res<lunco_core_session::LocalSession>,
    reg: Res<lunco_core_session::SessionRegistry>,
    drive: Res<lunco_core_session::LocalDriveInput>,
    settings: Res<VisualLeadSettings>,
    time: Res<Time>,
    mut state: ResMut<VisualLeadState>,
    // Single-body (raycast) rovers ONLY: an articulated rover's wheels are separate
    // physics bodies with joints, so rigidly offsetting their `GlobalTransform`
    // fights the joint solver → jitter. Those stay follow-authority (no lead).
    q_rovers: Query<
        (Entity, &lunco_core::GlobalEntityId),
        (
            With<lunco_core_session::NetReplicate>,
            Without<lunco_core_session::ArticulatedLink>,
            Without<lunco_core_session::ArticulatedVehicle>,
        ),
    >,
    q_children: Query<&Children>,
    mut q_gt: Query<&mut GlobalTransform>,
) {
    if !matches!(*role, lunco_core_session::NetworkRole::Client) || !settings.enabled {
        return;
    }
    let lead = settings.lead_secs;
    if lead <= 0.0 {
        return;
    }
    // Ease the offset toward its target over ~TAU seconds (frame-rate independent),
    // so tapping/releasing input never leaps or snaps the visual.
    const TAU: f32 = 0.12;
    let alpha = 1.0 - (-time.delta_secs() / TAU).exp();
    for (e, gid) in q_rovers.iter() {
        if !reg.owns(local.0, gid.get()) {
            continue;
        }
        let (throttle, steer) = drive.0.get(&gid.get()).copied().unwrap_or((0.0, 0.0));
        // Target offset from current input; eased into the persistent smoothed value.
        let tgt_yaw = steer as f32 * settings.yaw_rate * lead;
        let tgt_dist = throttle as f32 * settings.speed * lead;
        let slot = state.0.entry(gid.get()).or_insert((0.0, 0.0));
        slot.0 += (tgt_yaw - slot.0) * alpha;
        slot.1 += (tgt_dist - slot.1) * alpha;
        let (yaw, dist) = *slot;
        // Below a hair of offset, skip (also lets a released rover settle exactly).
        if yaw.abs() < 1e-4 && dist.abs() < 1e-4 {
            continue;
        }
        let (c, fwd) = {
            let Ok(gt) = q_gt.get(e) else { continue };
            let fwd = (gt.rotation() * Vec3::NEG_Z)
                .with_y(0.0)
                .normalize_or_zero();
            (gt.translation(), fwd)
        };
        // World rigid delta: yaw about the rover's centre, then translate forward.
        let d = bevy::math::Affine3A::from_translation(fwd * dist)
            * bevy::math::Affine3A::from_translation(c)
            * bevy::math::Affine3A::from_rotation_y(yaw)
            * bevy::math::Affine3A::from_translation(-c);
        // Collect the assembly (rover + all VISUAL descendants) and offset each GT.
        let mut all = vec![e];
        let mut stack = vec![e];
        while let Some(cur) = stack.pop() {
            if let Ok(children) = q_children.get(cur) {
                for ch in children.iter() {
                    all.push(ch);
                    stack.push(ch);
                }
            }
        }
        for ent in all {
            if let Ok(mut gt) = q_gt.get_mut(ent) {
                *gt = GlobalTransform::from(d * gt.affine());
            }
        }
    }
}

/// Commit the authenticated actions of one producer tick per vessel and fixed
/// tick, once they are [due](lunco_core_session::BufferedClientInputs::due):
/// the host runs each input for as many ticks as its producer did. The
/// co-simulation owner applies both backend values and persistent holds; the
/// acknowledgement advances only after each whole action succeeds.
///
/// A vessel whose queue holds more than
/// [`MAX_WAITING_PER_TARGET`](lunco_core_session::BufferedClientInputs::MAX_WAITING_PER_TARGET)
/// actions commits further producer ticks in the same fixed tick, in order, until
/// it is back at that bound. An action that cannot be committed ends its own
/// vessel's stream; the other vessels and the simulation continue.
pub fn apply_buffered_client_inputs(world: &mut World) {
    if world.resource::<lunco_core_session::NetworkRole>() != &lunco_core_session::NetworkRole::Host
    {
        return;
    }
    let mut gids = world
        .resource::<lunco_core_session::BufferedClientInputs>()
        .pending
        .keys()
        .copied()
        .collect::<Vec<_>>();
    gids.sort_unstable();
    let now = world.resource::<lunco_core_runtime::SimTick>().0;
    for gid in gids {
        let mut committed = false;
        loop {
            let frames = {
                let mut inputs = world.resource_mut::<lunco_core_session::BufferedClientInputs>();
                let over_bound = inputs.waiting(gid)
                    > lunco_core_session::BufferedClientInputs::MAX_WAITING_PER_TARGET;
                if !over_bound && (committed || !inputs.due(gid, now)) {
                    break;
                }
                inputs.peek_for_tick(gid)
            };
            if frames.is_empty() {
                break;
            }
            if let Err(detail) = commit_producer_tick(world, gid, &frames, now) {
                end_rejected_stream(world, gid, detail);
                break;
            }
            committed = true;
        }
    }
}

fn commit_producer_tick(
    world: &mut World,
    gid: u64,
    frames: &[lunco_core_session::InputFrame],
    now: u64,
) -> Result<(), String> {
    for frame in frames {
        let target = world
            .resource::<lunco_api::registry::ApiEntityRegistry>()
            .resolve(&lunco_core::GlobalEntityId::from_raw(gid))
            .ok_or_else(|| format!("network input target {gid} no longer exists"))?;
        lunco_cosim::apply_network_control_frame(world, target, frame)?;
        world
            .resource_mut::<lunco_core_session::BufferedClientInputs>()
            .commit(gid, frame.seq, now)?;
        world
            .resource_mut::<lunco_core_session::AppliedInputSeq>()
            .record(gid, Some(frame.producer), frame.seq);
    }
    Ok(())
}

/// End one vessel's remote control stream after an action it queued could not be
/// committed. Its waiting actions are dropped, its producer's earlier sequences
/// are refused, and its controller holds are released so it does not keep the
/// last admitted input. The producer's next action starts a new stream.
fn end_rejected_stream(world: &mut World, gid: u64, detail: String) {
    world
        .resource_mut::<lunco_core_session::BufferedClientInputs>()
        .end_stream(gid);
    let target = world
        .resource::<lunco_api::registry::ApiEntityRegistry>()
        .resolve(&lunco_core::GlobalEntityId::from_raw(gid));
    if let Some(target) = target {
        world.trigger(lunco_cosim_core::commands::ReleaseControlInputs { target });
    }
    world.trigger(lunco_core::RuntimeError {
        name: "network-control-frame".into(),
        message: format!("control stream for {gid} ended: {detail}"),
    });
}

/// A replay that stopped part-way leaves the client's physics state between two
/// ticks, so the client holds its own physics.
fn stop_rejected_replay(world: &mut World, gid: u64, detail: String) {
    let message = format!("prediction replay for {gid} stopped: {detail}");
    world.trigger(lunco_core::RuntimeError {
        name: "network-control-frame".into(),
        message: message.clone(),
    });
    if let Some(mut faults) = world.get_resource_mut::<lunco_core::RuntimeFaults>() {
        faults.raise(
            "network-control-frame-invalid",
            None,
            "network input",
            message,
        );
    }
    if let Some(mut holds) = world.get_resource_mut::<lunco_physics::PhysicsHolds>() {
        holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
    }
    if let Some(mut time) = world.get_resource_mut::<Time<Physics>>() {
        use lunco_physics::PhysicsTime;
        time.pause();
        time.advance_by(std::time::Duration::ZERO);
    }
}

/// Cap on the predicted-state history ring (~2 s at 60 Hz). Only the recent tail
/// (the unacked window) is ever compared.
const MAX_PREDICTED_HISTORY: usize = 128;

/// How many ticks after the last nonzero local input a vessel stays in the
/// predicted set (`maintain_owned_locally`). Was 30 (~0.5 s), but a rover released
/// at speed COASTS for seconds; lapsing mid-coast hands it to the kinematic-proxy
/// path, which drags it back toward the `INTERP_DELAY`-stale curve (~0.3 m/frame
/// backward steps caught by the render-jitter detector) — a visible warp on every
/// key release. ~4 s covers a coast-to-stop; an external push on a *parked* owned
/// rover still renders correctly after the longer lapse, and during the grace a
/// push is locally computable anyway now that other vehicles are predicted
/// (Step 4). Coasting itself is deterministic zero-input physics — predictable.
const PREDICT_GRACE_TICKS: u64 = 240;

/// Pure prediction-membership predicate (Phase A): a client predicts a body
/// locally iff it **owns** it AND it **drove it** within the grace window.
/// Extracted so the ownership × input-recency × tick logic is unit-tested without
/// an avian/render build. `last_active=0` = never driven → never predicted.
fn predicts_locally(owns: bool, last_active: u64, now: u64, grace: u64) -> bool {
    owns && last_active != 0 && now.saturating_sub(last_active) <= grace
}
// The reconciliation thresholds (eps_pos / eps_rot / snap_pos / blend) and the
// decision geometry live in `crate::reconcile_decision` /
// `ReconcileParams::default()` — the single source of truth shared by this live
// system and the `reconcile` unit tests (no avian/render build needed to test).

/// One recorded predicted state of the owned rover after one local fixed step.
/// The pose is the one the body reaches once its parked correction has drained,
/// so the history is the trajectory the corrections already account for.
#[derive(Clone, Copy)]
struct PredictedState {
    step: u64,
    pos: Vec3,
    rot: Quat,
    lv: DVec3,
    av: DVec3,
}

/// Per-vessel predicted-state history. Keyed by [`lunco_core::GlobalEntityId`]
/// raw `u64`. Client-only; empty otherwise.
#[derive(Default)]
struct BodyPredictionLog {
    ring: VecDeque<PredictedState>,
    /// The highest input seq the host has acknowledged to this peer.
    last_reconciled: u32,
    /// Host generation time of the newest snapshot already reconciled.
    last_sample: Option<f64>,
}

impl BodyPredictionLog {
    /// Move the whole recorded trajectory by a correction that was just parked.
    fn shift(&mut self, dpos: Vec3, drot: Quat, dlv: DVec3, dav: DVec3) {
        for state in &mut self.ring {
            state.pos += dpos;
            state.rot = (drot * state.rot).normalize();
            state.lv += dlv;
            state.av += dav;
        }
    }
}

/// History of the owned rover's predicted poses, keyed by gid.
#[derive(Resource, Default)]
pub struct PredictedStateLog(HashMap<u64, BodyPredictionLog>);

/// The number of fixed steps this client has run. Predicted states and the
/// steps that first integrated each input frame are counted on it, because the
/// simulation tick follows the host's and is not a local step count.
#[derive(Resource, Default)]
pub struct PredictionStep(pub u64);

/// Which local prediction step shows the host's state of a given host time.
///
/// A snapshot of a body this client simulates from its own input says how many
/// host steps have integrated the acknowledged input, and this client knows
/// which of its steps first integrated it. That pairs the snapshot's host time
/// with a local step. [`reconcile_owned_prediction`] keeps the newest pair and
/// [`reconcile_predicted_dynamic`] reads it for the bodies this client
/// simulates beside its own. [`forget_step_clock_when_following`] drops the
/// pair once this client simulates nothing, so the next drive starts from its
/// own first acknowledged input.
#[derive(Resource, Default)]
pub struct PredictionStepClock {
    /// A host time (s) and the local step that shows the host's state of it.
    anchor: Option<(f64, u64)>,
}

impl PredictionStepClock {
    /// The local step that shows the host's state of `host_secs`; `None`
    /// before the host has acknowledged an input of this drive.
    fn step_at(&self, host_secs: f64, secs_per_tick: f64) -> Option<u64> {
        let (anchor_secs, anchor_step) = self.anchor?;
        let ticks = ((host_secs - anchor_secs) / secs_per_tick).round();
        anchor_step.checked_add_signed(ticks as i64)
    }
}

/// Drop the [`PredictionStepClock`] pair once this client simulates no body
/// any more, neither its own nor one beside it.
pub fn forget_step_clock_when_following(
    mut step_clock: ResMut<PredictionStepClock>,
    q_simulated: Query<
        (),
        Or<(
            With<lunco_core_session::OwnedLocally>,
            With<lunco_core_session::PredictedDynamic>,
        )>,
    >,
) {
    if step_clock.anchor.is_some() && q_simulated.is_empty() {
        step_clock.anchor = None;
    }
}

/// One post-step state of a body this client simulates beside its own, in the
/// grid-absolute frame of the snapshots.
#[derive(Clone, Copy)]
struct FreePredictedState {
    step: u64,
    pos: DVec3,
    rot: Quat,
    lv: DVec3,
    av: DVec3,
}

#[derive(Default)]
struct FreePredictionLog {
    ring: VecDeque<FreePredictedState>,
    /// Host time of the newest snapshot that was compared.
    last_sample: Option<f64>,
}

impl FreePredictionLog {
    /// Move the whole recorded trajectory by a correction that was just parked.
    fn shift(&mut self, dpos: DVec3, drot: Quat, dlv: DVec3, dav: DVec3) {
        for state in &mut self.ring {
            state.pos += dpos;
            state.rot = (drot * state.rot).normalize();
            state.lv += dlv;
            state.av += dav;
        }
    }
}

/// Predicted states of the bodies this client simulates beside its own
/// ([`lunco_core_session::PredictedDynamic`]), keyed by gid. A body has an
/// entry only while it is simulated here.
#[derive(Resource, Default)]
pub struct FreePredictedStateLog(HashMap<u64, FreePredictionLog>);

/// Record the post-step state of every body this client simulates beside its
/// own, after [`record_predicted_state`] has counted the step. A body that is
/// followed again loses its history.
pub fn record_free_predicted_state(
    role: Res<lunco_core_session::NetworkRole>,
    step: Res<PredictionStep>,
    mut log: ResMut<FreePredictedStateLog>,
    q: Query<
        (
            &lunco_core::GlobalEntityId,
            &Position,
            &Rotation,
            &LinearVelocity,
            &AngularVelocity,
            Option<&PendingCorrection>,
            Has<avian3d::prelude::Sleeping>,
        ),
        With<lunco_core_session::PredictedDynamic>,
    >,
) {
    if !matches!(*role, lunco_core_session::NetworkRole::Client) {
        return;
    }
    let mut simulated = HashSet::new();
    for (gid, position, rotation, linear, angular, pending, sleeping) in &q {
        simulated.insert(gid.get());
        let pending = pending.copied().unwrap_or_default();
        // A sleeping body keeps its last velocity in its components and does
        // not move by it; the host sends such a body as at rest.
        let awake = |velocity: Vec3| {
            if sleeping {
                DVec3::ZERO
            } else {
                velocity.as_dvec3()
            }
        };
        let ring = &mut log.0.entry(gid.get()).or_default().ring;
        ring.push_back(FreePredictedState {
            step: step.0,
            pos: position.0 + pending.pos.as_dvec3(),
            rot: (pending.rot * rotation.0).normalize(),
            lv: awake(linear.0),
            av: awake(angular.0),
        });
        while ring.len() > MAX_PREDICTED_HISTORY {
            ring.pop_front();
        }
    }
    log.0.retain(|gid, _| simulated.contains(gid));
}

/// Client predict-own: record the owned rover's post-step state each fixed
/// tick, and the step that first integrated each new input frame.
/// Runs in `FixedPostUpdate` after avian writeback, after
/// [`reconcile_owned_prediction`]. Reads `Transform` (post-writeback = the
/// avian pose, f32) so it never touches avian's f64 `Rotation` component.
pub fn record_predicted_state(
    role: Res<lunco_core_session::NetworkRole>,
    mut step: ResMut<PredictionStep>,
    mut input_log: ResMut<lunco_core_session::OwnedInputLog>,
    mut hist: ResMut<PredictedStateLog>,
    q: Query<
        (
            &lunco_core::GlobalEntityId,
            &Transform,
            Option<&LinearVelocity>,
            Option<&AngularVelocity>,
            Option<&PendingCorrection>,
            Has<avian3d::prelude::Sleeping>,
        ),
        (
            With<lunco_core_session::OwnedLocally>,
            Without<lunco_core_session::ArticulatedLink>,
        ),
    >,
) {
    if !matches!(*role, lunco_core_session::NetworkRole::Client) {
        return;
    }
    step.0 += 1;
    for (gid, tf, lin, ang, pending, sleeping) in q.iter() {
        // A frame committed since the previous step was first integrated by
        // this one. Only a step this peer simulated counts: a frame committed
        // while the body still followed the host waits for the first step
        // after the body was taken over.
        if let Some(log) = input_log.0.get_mut(&gid.get()) {
            let stamped = log.integrated.back().map_or(0, |(seq, _)| *seq);
            for frame in log.frames.iter().filter(|frame| frame.seq > stamped) {
                log.integrated.push_back((frame.seq, step.0));
            }
        }
        let pending = pending.copied().unwrap_or_default();
        let vlog = hist.0.entry(gid.get()).or_default();
        // A sleeping body keeps its last velocity in its components and does
        // not move by it; the host sends such a body as at rest.
        let awake = |velocity: DVec3| if sleeping { DVec3::ZERO } else { velocity };
        vlog.ring.push_back(PredictedState {
            step: step.0,
            pos: tf.translation + pending.pos,
            rot: (pending.rot * tf.rotation).normalize(),
            lv: awake(lin.map_or(DVec3::ZERO, |v| v.0.as_dvec3())),
            av: awake(ang.map_or(DVec3::ZERO, |v| v.0.as_dvec3())),
        });
        while vlog.ring.len() > MAX_PREDICTED_HISTORY {
            vlog.ring.pop_front();
        }
    }
}

// ─────────────────────────── Deterministic rollback ───────────────────────────
//
// The proper fix for predict-own divergence. The old `reconcile_owned_prediction`
// BLENDS toward authority — a proportional controller that fights the live drive
// and, under a changing (steering) input, never settles: the post-turn wobble.
//
// Rollback instead RE-DERIVES the present from the authoritative past: snap the
// rover to the state the host actually had at the acked tick, then deterministically
// re-simulate every input we've sent since. The replay schedule is deterministic,
// so the replay reproduces the host's trajectory exactly — the rover responds
// immediately to local input AND carries no accumulating error, at any ping.
//
// Covered by the headless rollback-replay integration tests. A public-state-only
// restore deliberately needs no solver warm-start/contact-cache restoration,
// which is what makes it implementable from a network snapshot.

/// Enable deterministic rollback (`LUNCO_ROLLBACK=1`). Default OFF: the shipped
/// path stays the current reconcile, so this cannot regress anything until chosen.
pub fn rollback_enabled() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| std::env::var("LUNCO_ROLLBACK").is_ok_and(|v| v == "1" || v == "true"))
}

/// Don't rollback for noise. Below this the prediction already matches authority,
/// and re-simulating would burn N physics steps to move the rover a few mm.
const ROLLBACK_POS_EPS: f64 = 0.02; // m
/// Rotation error (radians) that also justifies a re-simulation — heading error is
/// what actually compounds under drive, so it gets its own (tight) trigger.
const ROLLBACK_ROT_EPS: f64 = 0.01; // ~0.6°
/// Safety cap on replayed steps per correction. At 60 Hz this is ~0.5 s of unacked
/// input (≈500 ms RTT). Beyond it we snap without replay rather than stall the frame.
const MAX_REPLAY_STEPS: usize = 32;

/// Full physics state of ONE rigid body — everything a rollback restore needs, and
/// exactly what avian reconverges from (no warm-start/contact caches; see the probe).
#[derive(Clone, Copy)]
struct RbState {
    pos: DVec3,
    rot: DQuat,
    lv: DVec3,
    av: DVec3,
}

/// The owned rover's ENTIRE articulated assembly at one input `seq`.
///
/// Why the whole assembly and not just the chassis: `apply_net_replication` excludes
/// `ArticulatedLink`, so the wire carries the CHASSIS ONLY (the client rebuilds wheels
/// from it). Snapping just the chassis to authority would leave its four wheel bodies
/// behind and tear the revolute joints apart. So we keep a client-LOCAL history of every
/// link (zero wire cost) and restore the assembly as a RIGID BODY — chassis lands exactly
/// on authority while suspension compression, steer angle and wheel spin stay internally
/// consistent.
#[derive(Clone)]
struct AssemblyState {
    seq: u32,
    chassis: RbState,
    links: Vec<(Entity, RbState)>,
}

/// Per-gid ring of recent assembly states, keyed by the input seq that produced them.
#[derive(Resource, Default)]
pub struct AssemblyHistory(HashMap<u64, VecDeque<AssemblyState>>);

fn rb_state(p: &Position, r: &Rotation, lv: &LinearVelocity, av: &AngularVelocity) -> RbState {
    RbState {
        pos: p.0,
        rot: r.0.as_dquat(),
        lv: lv.0.as_dvec3(),
        av: av.0.as_dvec3(),
    }
}

/// Record the owned rover's full assembly each fixed tick, keyed by the input seq
/// applied that tick — the history rollback rewinds into. `FixedPostUpdate` after
/// avian writeback (so it captures the post-step truth), and NOT during a replay.
pub fn record_assembly_state(
    input_log: Res<lunco_core_session::OwnedInputLog>,
    mut hist: ResMut<AssemblyHistory>,
    // The chassis: owned + articulated root. `propagate_owned_to_links` mirrors
    // `OwnedLocally` onto the wheels too, so links MUST be excluded here or each
    // wheel would be mistaken for a chassis.
    q_chassis: Query<
        (
            Entity,
            &lunco_core::GlobalEntityId,
            &Position,
            &Rotation,
            &LinearVelocity,
            &AngularVelocity,
        ),
        (
            With<lunco_core_session::OwnedLocally>,
            Without<lunco_core_session::ArticulatedLink>,
        ),
    >,
    // Every rigid body in the rover, found by walking the subtree — NOT by assuming
    // the wheels are direct children of the body that carries the gid. That
    // assumption produced `links=0` in the live client: the rollback snapped the
    // chassis to authority, left the four wheel bodies behind (they were even
    // *restored* afterwards as part of the frozen set), tore the revolute joints,
    // and launched the rover tens of metres. Walk the real hierarchy instead.
    q_children: Query<&Children>,
    q_body: Query<(&Position, &Rotation, &LinearVelocity, &AngularVelocity), With<RigidBody>>,
) {
    if !rollback_enabled() {
        return;
    }
    for (chassis_e, gid, p, r, lv, av) in q_chassis.iter() {
        let g = gid.get();
        let Some(seq) = input_log
            .0
            .get(&g)
            .and_then(|l| l.frames.back())
            .map(|f| f.seq)
        else {
            continue;
        };
        let ring = hist.0.entry(g).or_default();
        if ring.back().is_some_and(|s| s.seq == seq) {
            continue; // one record per input seq
        }
        let links = collect_assembly_links(chassis_e, &q_children, &q_body);
        ring.push_back(AssemblyState {
            seq,
            chassis: rb_state(p, r, lv, av),
            links,
        });
        while ring.len() > MAX_PREDICTED_HISTORY {
            ring.pop_front();
        }
    }
}

/// Every rigid body in the rover's subtree (wheels, bogies, any jointed part),
/// excluding the root itself. Breadth-first over `Children`, so it doesn't care how
/// deeply the USD prim hierarchy nests the links under the articulation root.
fn collect_assembly_links(
    root: Entity,
    q_children: &Query<&Children>,
    q_body: &Query<(&Position, &Rotation, &LinearVelocity, &AngularVelocity), With<RigidBody>>,
) -> Vec<(Entity, RbState)> {
    let mut out = Vec::new();
    let mut stack: Vec<Entity> = q_children
        .get(root)
        .map(|c| c.iter().collect())
        .unwrap_or_default();
    while let Some(e) = stack.pop() {
        if let Ok((p, r, lv, av)) = q_body.get(e) {
            out.push((e, rb_state(p, r, lv, av)));
        }
        if let Ok(children) = q_children.get(e) {
            stack.extend(children.iter());
        }
    }
    out
}

/// Split recorded inputs into the physical ticks that produced them.
fn physical_ticks(
    mut frames: &[lunco_core_session::InputFrame],
) -> Vec<&[lunco_core_session::InputFrame]> {
    let mut ticks = Vec::new();
    while !frames.is_empty() {
        let (tick, rest) = frames.split_at(lunco_core_session::physical_tick_len(frames));
        ticks.push(tick);
        frames = rest;
    }
    ticks
}

/// Advance physics exactly one deterministic tick, replaying its `inputs` — the same
/// (actuation → solve) pair a live fixed tick performs, and nothing else.
///
/// Mirrors avian's `run_physics_schedule`: we cannot call that (it is a system inside
/// `FixedPostUpdate`) nor re-enter `FixedMain` (Bevy takes a schedule OUT of the world
/// to run it, so re-entrancy is impossible — and it would re-run every unrelated fixed
/// system N times per correction). Instead: run the mirrored actuation chain
/// (`RollbackReplay`), then step `PhysicsSchedule` by the fixed delta.
fn replay_one_tick(
    world: &mut World,
    chassis: Entity,
    inputs: &[lunco_core_session::InputFrame],
) -> Result<(), String> {
    for input in inputs {
        lunco_cosim::replay_control_frame(world, chassis, input)?;
    }

    let dt = world.resource::<Time<Fixed>>().delta();

    // Actuation runs on the FIXED clock, as it does live.
    *world.resource_mut::<Time>() = world.resource::<Time<Fixed>>().as_generic();
    world.run_schedule(lunco_core_runtime::RollbackReplay);
    // A terminal fault raised by the exchange has invalidated the state the
    // solver would integrate.
    if let Some(fault) = world
        .get_resource::<lunco_core::RuntimeFaults>()
        .and_then(|faults| faults.first.as_ref())
    {
        return Err(format!(
            "the replayed exchange raised {}: {}",
            fault.kind, fault.detail
        ));
    }

    // Solve. Advance the physics + substep clocks exactly as avian's driver does,
    // then run the schedule (which includes the big_space bridge's Prepare/Writeback).
    world.resource_mut::<Time<Physics>>().advance_by(dt);
    let SubstepCount(substeps) = *world.resource::<SubstepCount>();
    world
        .resource_mut::<Time<Substeps>>()
        .advance_by(dt.div_f64(substeps as f64));
    *world.resource_mut::<Time>() = world.resource::<Time<Physics>>().as_generic();
    world.run_schedule(PhysicsSchedule);
    Ok(())
}

/// How many recorded physical ticks a replay covered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReplayedTicks {
    /// Ticks re-simulated, at most [`MAX_REPLAY_STEPS`].
    pub replayed: usize,
    /// Ticks the frames span.
    pub recorded: usize,
}

/// Re-simulate `frames` over the present physics state, one physics step per
/// physical tick that produced them.
///
/// The replay borrows the live clocks: the generic, physics and substep clocks
/// read the same after it as before, whether it completes or stops. It stops at
/// the first frame its endpoint refuses and at the first terminal fault of the
/// exchange, before the solver integrates that tick.
pub fn replay_input_frames(
    world: &mut World,
    chassis: Entity,
    frames: &[lunco_core_session::InputFrame],
) -> Result<ReplayedTicks, String> {
    let ticks = physical_ticks(frames);
    let replayed = ticks.len().min(MAX_REPLAY_STEPS);
    let clocks = (
        *world.resource::<Time>(),
        *world.resource::<Time<Physics>>(),
        *world.resource::<Time<Substeps>>(),
    );
    world
        .resource_mut::<lunco_core_runtime::RollbackInProgress>()
        .0 = true;
    let result = ticks
        .iter()
        .take(replayed)
        .try_for_each(|inputs| replay_one_tick(world, chassis, inputs));
    world
        .resource_mut::<lunco_core_runtime::RollbackInProgress>()
        .0 = false;
    (
        *world.resource_mut::<Time>(),
        *world.resource_mut::<Time<Physics>>(),
        *world.resource_mut::<Time<Substeps>>(),
    ) = clocks;
    result.map(|()| ReplayedTicks {
        replayed,
        recorded: ticks.len(),
    })
}

/// **Deterministic rollback reconciliation** for the owned, locally-predicted rover.
///
/// On each snapshot that acks a NEW input seq: if our prediction at that seq diverged
/// from authority, rewind the whole assembly onto the authoritative state and re-simulate
/// every unacked input forward to the present. The rover therefore always shows a state
/// that is (a) derived from the host's truth and (b) already includes every input the
/// player has pressed since — immediate response, no accumulating error.
///
/// Exclusive, in `Update` (after `ingest_snapshots`, so the freshest ack is visible) —
/// it MUST live outside the fixed loop to run schedules at all.
pub fn rollback_owned_prediction(world: &mut World) {
    if !rollback_enabled() {
        return;
    }
    // A faulted simulation is held; a replay would step it.
    if world
        .get_resource::<lunco_core::RuntimeFaults>()
        .is_some_and(lunco_core::RuntimeFaults::active)
    {
        return;
    }

    // ── Gather the owned chassis + its ack, without holding any borrows ──
    let mut owned: Vec<(Entity, u64)> = Vec::new();
    {
        let mut q = world.query_filtered::<(Entity, &lunco_core::GlobalEntityId), (
            With<lunco_core_session::OwnedLocally>,
            Without<lunco_core_session::ArticulatedLink>,
        )>();
        for (e, gid) in q.iter(world) {
            owned.push((e, gid.get()));
        }
    }
    if owned.is_empty() {
        return;
    }
    // Which owned bodies are articulated (have joints that a partial restore would tear).
    let articulated_set: HashSet<Entity> = {
        let mut q = world.query_filtered::<Entity, With<lunco_core_session::ArticulatedVehicle>>();
        q.iter(world).collect()
    };

    for (chassis, gid) in owned {
        // Authority + the highest input seq the host has applied for us.
        let Some(sample) = world
            .resource::<InterpBuffers>()
            .0
            .get(&gid)
            .and_then(|b| b.back())
            .copied()
        else {
            continue;
        };
        let ack = sample.last_input_seq;
        if ack == 0 {
            continue; // host hasn't applied any of our input yet
        }
        // STALE-ACK GUARD (review N1) — same reasoning as `reconcile_owned_prediction`:
        // an ack above the highest seq we ever minted belongs to the vessel's PREVIOUS
        // owner, and latching it as `last_reconciled` disables this path permanently.
        let next_seq = world
            .resource::<lunco_core_session::OwnedInputLog>()
            .0
            .get(&gid)
            .map_or(0, |l| l.next_seq);
        if ack > next_seq {
            continue;
        }
        // One rollback per new ack.
        {
            let mut hist = world.resource_mut::<PredictedStateLog>();
            let vlog = hist.0.entry(gid).or_default();
            if ack <= vlog.last_reconciled {
                continue;
            }
            vlog.last_reconciled = ack;
        }

        // The assembly as WE predicted it at the acked seq — the rewind target.
        let Some(pred) = world
            .resource::<AssemblyHistory>()
            .0
            .get(&gid)
            .and_then(|ring| ring.iter().find(|s| s.seq == ack))
            .cloned()
        else {
            continue; // no recorded assembly for that seq (just promoted) — nothing to rewind
        };

        // Authoritative chassis state (f64 absolute position — gap A).
        let auth = RbState {
            pos: sample.pos_world.0,
            rot: sample.rot.as_dquat(),
            lv: sample.lv,
            av: sample.av,
        };

        // ── Divergence test: did the prediction actually miss? ──
        let dpos = (auth.pos - pred.chassis.pos).length();
        let drot = auth.rot.angle_between(pred.chassis.rot);
        let diverged = dpos > ROLLBACK_POS_EPS || drot > ROLLBACK_ROT_EPS;

        // Inputs we've sent that the host hasn't acked — the ones to re-simulate.
        let unacked: Vec<lunco_core_session::InputFrame> = world
            .resource::<lunco_core_session::OwnedInputLog>()
            .0
            .get(&gid)
            .map(|l| l.frames.iter().filter(|f| f.seq > ack).cloned().collect())
            .unwrap_or_default();

        // SAFETY GATE: an articulated rover whose links we failed to gather must NEVER
        // be rolled back. Seating the chassis alone while its wheels stay put tears the
        // revolute joints apart and launches the vehicle — the exact catastrophic
        // failure observed live (`links=0`). Better to leave the body uncorrected
        // (a wobble) than to destroy it.
        let articulated = articulated_set.contains(&chassis);
        if diverged && articulated && pred.links.is_empty() {
            warn!(
                "[rollback] gid={gid}: articulated rover has NO recorded links — refusing to \
                 roll back (would tear the joints). Skipping correction."
            );
            continue;
        }

        if diverged {
            // ── RIGID RE-FRAME: move the WHOLE assembly onto authority ──
            // The wire carries only the chassis, so derive the correction as a rigid
            // transform of the assembly: chassis snaps exactly to authority, and every
            // link is carried with it, preserving joint/suspension/steer/spin state.
            let d_rot = auth.rot * pred.chassis.rot.inverse();
            let mut restore: Vec<(Entity, RbState)> = Vec::with_capacity(pred.links.len() + 1);
            restore.push((chassis, auth));
            for (link_e, link) in &pred.links {
                restore.push((
                    *link_e,
                    RbState {
                        pos: auth.pos + d_rot * (link.pos - pred.chassis.pos),
                        rot: d_rot * link.rot,
                        lv: auth.lv + d_rot * (link.lv - pred.chassis.lv),
                        av: auth.av + d_rot * (link.av - pred.chassis.av),
                    },
                ));
            }

            // Freeze the rest of the world: save every other non-static body and restore
            // it after the replay. Re-simulation must not advance bodies that already
            // live on their own authoritative timeline (proxies) or double-step props.
            // They still act as colliders at their current pose, so contacts stay real.
            let mut frozen: Vec<(Entity, RbState)> = Vec::new();
            {
                let assembly: HashSet<Entity> = restore.iter().map(|(e, _)| *e).collect();
                let mut q = world.query::<(
                    Entity,
                    &RigidBody,
                    &Position,
                    &Rotation,
                    &LinearVelocity,
                    &AngularVelocity,
                )>();
                for (e, rb, p, r, lv, av) in q.iter(world) {
                    if matches!(*rb, RigidBody::Static) || assembly.contains(&e) {
                        continue;
                    }
                    frozen.push((e, rb_state(p, r, lv, av)));
                }
            }

            if !apply_states(world, &restore) {
                return;
            }
            let ticks = match replay_input_frames(world, chassis, &unacked) {
                Ok(ticks) => ticks,
                Err(detail) => {
                    stop_rejected_replay(world, gid, detail);
                    return;
                }
            };
            // Put the frozen world back exactly as it was (they moved under gravity /
            // their own velocity during the replay steps).
            if !apply_states(world, &frozen) {
                return;
            }

            debug!(
                "[rollback] gid={gid} ack={ack} dpos={dpos:.3}m drot={drot:.3}rad replayed={} \
                 (unacked={}) links={} frozen={}",
                ticks.replayed,
                ticks.recorded,
                pred.links.len(),
                frozen.len()
            );
            if ticks.recorded > MAX_REPLAY_STEPS {
                warn!(
                    "[rollback] gid={gid}: {} unacked ticks exceed cap {MAX_REPLAY_STEPS} — \
                     snapped without full replay (latency too high?)",
                    ticks.recorded
                );
            }
        }

        // Prune what the ack has retired, whether or not we rolled back.
        if let Some(il) = world
            .resource_mut::<lunco_core_session::OwnedInputLog>()
            .0
            .get_mut(&gid)
        {
            while il.frames.front().is_some_and(|f| f.seq <= ack) {
                il.frames.pop_front();
            }
        }
        if let Some(ring) = world.resource_mut::<AssemblyHistory>().0.get_mut(&gid) {
            while ring.front().is_some_and(|s| s.seq < ack) {
                ring.pop_front();
            }
        }
    }
}

/// Seat a batch of bodies' public physics state (the only state a rollback may touch).
fn apply_states(world: &mut World, states: &[(Entity, RbState)]) -> bool {
    if states.iter().any(|(_, state)| {
        !lunco_physics::avian_backend_pose_is_valid(state.pos, state.rot)
            || !lunco_physics::avian_backend_vector_is_valid(state.lv)
            || !lunco_physics::avian_backend_vector_is_valid(state.av)
    }) {
        let detail = "rollback state cannot be represented by the native physics backend";
        if let Some(mut faults) = world.get_resource_mut::<lunco_core::RuntimeFaults>() {
            faults.raise(
                "network-physics-state-invalid",
                None,
                "network rollback",
                detail,
            );
        }
        if let Some(mut holds) = world.get_resource_mut::<lunco_physics::PhysicsHolds>() {
            holds.set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, true);
        }
        error!("[network] network-physics-state-invalid: {detail}");
        return false;
    }
    // Canonical replay/history remains f64. These checked writes are the native f32 boundary.
    for (e, s) in states {
        let Ok(mut em) = world.get_entity_mut(*e) else {
            continue;
        };
        if let Some(mut p) = em.get_mut::<Position>() {
            p.0 = s.pos;
        }
        if let Some(mut r) = em.get_mut::<Rotation>() {
            r.0 = s.rot.as_quat();
        }
        if let Some(mut lv) = em.get_mut::<LinearVelocity>() {
            lv.0 = s.lv.as_vec3();
        }
        if let Some(mut av) = em.get_mut::<AngularVelocity>() {
            av.0 = s.av.as_vec3();
        }
    }
    true
}

/// Client predict-own reconciliation. GENERAL over any owned,
/// locally-predicted moving body: it keys off
/// [`lunco_core_session::OwnedLocally`] and its gid, and corrects an arbitrary
/// dynamic body's pose and velocity. Only the input that drives the body, such
/// as a `SetPorts` throttle/steer write, is domain-specific.
///
/// A snapshot says which input `seq` the host last applied and how many of its
/// physics steps have integrated that input. This peer knows which of its own
/// steps first integrated the same `seq`, so the snapshot is compared with the
/// state this peer predicted the same number of steps later: the same instant
/// on both timelines, whatever the latency and however long the input has been
/// held. **If they agree — the common case — nothing happens**: the body runs
/// on its own physics with no backward tug. A divergence is the prediction
/// error at that instant; it is applied to the *present* pose and velocity, and
/// to the recorded history, so the next snapshot measures only what is left.
///
/// Runs in `FixedPostUpdate` after avian writeback. No-op on host/standalone
/// (no `OwnedLocally`, empty buffers).
pub fn reconcile_owned_prediction(
    buffers: Res<InterpBuffers>,
    registry: Res<lunco_api::registry::ApiEntityRegistry>,
    timeline: Res<lunco_core_runtime::SimulationTimeline>,
    mut input_lead: ResMut<InputLead>,
    mut step_clock: ResMut<PredictionStepClock>,
    mut hist: ResMut<PredictedStateLog>,
    mut input_log: ResMut<lunco_core_session::OwnedInputLog>,
    // Desync detection (review N3): every compared snapshot feeds the per-body gauge.
    mut divergence: ResMut<crate::session::DivergenceStats>,
    q_owned: Query<
        &lunco_core::GlobalEntityId,
        (
            With<lunco_core_session::OwnedLocally>,
            Without<lunco_core_session::ArticulatedLink>,
        ),
    >,
    mut q: Query<(
        &mut Transform,
        Option<&mut Position>,
        Option<&mut Rotation>,
        Option<&mut LinearVelocity>,
        Option<&mut AngularVelocity>,
        Option<&mut PendingCorrection>,
    )>,
    mut commands: Commands,
) {
    for gid in q_owned.iter() {
        let g = gid.get();
        // Newest snapshot = authoritative state + the highest input seq the host
        // has applied for this rover.
        let Some(sample) = buffers.0.get(&g).and_then(|b| b.back()).copied() else {
            continue;
        };
        let ack = sample.last_input_seq;
        if ack == 0 {
            continue; // host hasn't applied any of our inputs yet
        }
        // STALE-ACK GUARD (review N1). An ack can only be ours if we have actually
        // MINTED that seq. A snapshot still carrying the PREVIOUS owner's watermark
        // — in flight, or sitting in `InterpBuffers`, when we took possession —
        // must not be compared with our own input stream, which restarts at 1. The
        // host resets the watermark on re-possession (`sync_applied_seq_owners`);
        // this is the client-side half, and it covers the in-flight window.
        let Some(il) = input_log.0.get_mut(&g) else {
            continue;
        };
        if ack > il.next_seq {
            continue;
        }
        let Some(vlog) = hist.0.get_mut(&g) else {
            continue;
        };
        if vlog
            .last_sample
            .is_some_and(|handled| sample.gen_t <= handled)
        {
            continue; // already handled this snapshot
        }
        vlog.last_sample = Some(sample.gen_t);
        vlog.last_reconciled = vlog.last_reconciled.max(ack);
        // The first acknowledgement of a frame places the host's clock against
        // this client's: the host's first step with the frame started from the
        // state `input_steps` ticks before this snapshot.
        if sample.input_steps > 0
            && let Some(frame) = il.frames.iter().find(|frame| frame.seq == ack)
        {
            let started_from =
                sample.gen_t - f64::from(sample.input_steps) * timeline.secs_per_tick();
            input_lead.observe(
                started_from - timeline.seconds_at(lunco_core_runtime::SimTick(frame.tick)),
            );
        }
        // Acknowledged frames are done; the acknowledged frame's own step stays
        // as the anchor of the comparison.
        while il.frames.front().is_some_and(|f| f.seq <= ack) {
            il.frames.pop_front();
        }
        while il.integrated.front().is_some_and(|(seq, _)| *seq < ack) {
            il.integrated.pop_front();
        }
        let Some(&(_, first_step)) = il.integrated.front().filter(|(seq, _)| *seq == ack) else {
            continue; // the acknowledged frame's step is not known
        };
        if sample.input_steps == 0 {
            continue; // the host has not stepped with this input yet
        }
        let step = first_step + u64::from(sample.input_steps) - 1;
        step_clock.anchor = Some((sample.gen_t, step));
        // A later frame this peer integrated by then is one the host had not
        // applied in this snapshot, so the two states are not comparable.
        if il
            .integrated
            .get(1)
            .is_some_and(|(_, later)| *later <= step)
        {
            continue;
        }
        while vlog.ring.front().is_some_and(|s| s.step < step) {
            vlog.ring.pop_front();
        }
        let Some(hs) = vlog.ring.front().copied().filter(|s| s.step == step) else {
            continue; // not predicted yet, or older than the history
        };

        // Resolve the body so we can read its present pose (the correction is
        // expressed relative to "now") and mutate it.
        let Some(e) = registry.resolve(&lunco_core::GlobalEntityId::from_raw(g)) else {
            continue;
        };
        let Ok((mut tf, pos, rot, lin, ang, off)) = q.get_mut(e) else {
            continue;
        };

        let decision = crate::reconcile_decision(
            hs.pos,
            hs.rot,
            tf.translation,
            tf.rotation,
            sample.pos,
            sample.rot,
            sample.lv.length() as f32,
            crate::ReconcileParams::default(),
        );
        // DESYNC GAUGE (review N3). The error at the same instant IS the
        // prediction error, so this is the honest per-body divergence — recorded
        // on every compared snapshot, InSync included, so the gauge shows the
        // healthy baseline too.
        let err_m = (sample.pos - hs.pos).length();
        // Along the host's travel: how far ahead the host is, and how much faster.
        let heading = sample.lv.normalize_or_zero();
        trace!(
            "[reconcile] gid={g:x} ack={ack} step={step} err_mm={:.1} verr_mm_s={:.1} \
             host_speed={:.4} host_ahead_mm={:.1} host_faster_mm_s={:.1} \
             err_xyz_mm={:.1?} verr_xyz_mm_s={:.1?} host_turned_mrad={:.2?} {decision:?}",
            err_m * 1000.0,
            (sample.lv - hs.lv).length() * 1000.0,
            sample.lv.length(),
            (sample.pos - hs.pos).dot(heading.as_vec3()) * 1000.0,
            (sample.lv - hs.lv).dot(heading) * 1000.0,
            (sample.pos - hs.pos) * 1000.0,
            (sample.lv - hs.lv) * 1000.0,
            (sample.rot * hs.rot.inverse()).to_scaled_axis() * 1000.0,
        );
        if divergence.observe(g, crate::session::PredictionKind::Owned, err_m) {
            warn!(
                "[desync] owned gid={g:x} diverging: {err_m:.2} m at ack seq={ack} for \
                 {} consecutive snapshots (max {:.2} m). The prediction is not tracking the host.",
                divergence.warn_streak,
                divergence.bodies.get(&g).map_or(err_m, |b| b.max_m),
            );
        }
        match decision {
            // COMMON CASE: prediction matched authority → leave the body alone.
            crate::Reconciliation::InSync => {}
            // Park the correction as a residual; `drain_pending_corrections`
            // applies it to physics `Position`/`Rotation` a few cm/degrees per
            // fixed tick, which avian writeback + transform-interpolation render
            // smoothly. Writing the pose (or `Transform`) here instead pops the
            // body and resets `bevy_transform_interpolation`'s easing.
            crate::Reconciliation::Correct {
                pos: new_pos,
                rot: new_rot,
            } => {
                let dpos = new_pos - tf.translation;
                let drot = (new_rot * tf.rotation.inverse()).normalize();
                match off {
                    Some(mut pc) => {
                        pc.pos += dpos;
                        pc.rot = (drot * pc.rot).normalize();
                    }
                    None => {
                        commands.entity(e).try_insert(PendingCorrection {
                            pos: dpos,
                            rot: drot,
                        });
                    }
                }
                // The velocity error at that instant, by the same fraction as the
                // pose error. The snapshot's own velocity is not the present
                // one: the body has moved on by the latency since.
                let blend = f64::from(crate::ReconcileParams::default().blend);
                let dlv = (sample.lv - hs.lv) * blend;
                let dav = (sample.av - hs.av) * blend;
                if let Some(mut l) = lin {
                    l.0 = (l.0.as_dvec3() + dlv).as_vec3();
                }
                if let Some(mut a) = ang {
                    a.0 = (a.0.as_dvec3() + dav).as_vec3();
                }
                vlog.shift(dpos, drot, dlv, dav);
            }
            // Gross desync: teleport semantics — seat pose and velocity directly
            // (Transform included; the interpolation easing-reset on a real
            // teleport is exactly what we want) and drop any queued residual.
            crate::Reconciliation::Snap {
                pos: new_pos,
                rot: new_rot,
            } => {
                divergence.note_rebaseline(g);
                warn!(
                    "[desync] owned gid={g:x} REBASELINED (snap {:.1} m to authority at ack \
                     seq={ack}) — prediction grossly desynced",
                    (sample.pos - tf.translation).length()
                );
                tf.translation = new_pos;
                tf.rotation = new_rot;
                if let Some(mut p) = pos {
                    p.0 = sample.pos_world.0;
                }
                if let Some(mut r) = rot {
                    r.0 = new_rot;
                }
                if let Some(mut l) = lin {
                    l.0 = sample.lv.as_vec3();
                }
                if let Some(mut a) = ang {
                    a.0 = sample.av.as_vec3();
                }
                if let Some(mut pc) = off {
                    *pc = PendingCorrection::default();
                }
                vlog.ring.clear();
            }
        }
    }
}

/// Client Phase B (design in git history): mark **every replicated free dynamic
/// prop** (a ball / crate / cone — whether runtime-spawned OR authored scene
/// content) as [`crate::session::ContactPredictable`] — *eligible* to become a
/// locally-`Dynamic` [`lunco_core_session::PredictedDynamic`] body, but only transiently,
/// from the moment an owned body comes near it (`promote_contacting_proxies`). Until then it
/// stays a kinematic snapshot proxy, perfectly synced to authority. This is the
/// fix for the old "predict every prop the moment it's seen" design, whose N
/// permanently-Dynamic bodies drifted then piled into chaos (see
/// `ContactPredictable`'s doc). Bump a prop and it still yields live in the same
/// contact — the eligibility just defers the `Dynamic` flip to the contact window.
///
/// The cosim guard is now [`lunco_core_session::NotPredictable`] ALONE — stamped on every
/// cosim-driven / server-only body by `tag_cosim_opaque` and the USD net policy
/// (balloons / `CosimTarget`, whose forces are server-only and not locally
/// computable). That marker was added precisely so the structural
/// `SkipContentStamp` guard wouldn't have to be the only thing (see
/// `NotPredictable`'s doc) — so we no longer restrict to runtime spawns, which
/// had frozen plain scene-content physics props server-only. Wheeled vehicles
/// (a rover root, identified by `MobilityRoot`) and the possessed rover (`OwnedLocally`)
/// are excluded — they have their own paths. A `Static` prop is left alone.
/// Client-only.
pub fn maintain_predicted_dynamic(
    role: Res<lunco_core_session::NetworkRole>,
    mut commands: Commands,
    q_add: Query<
        (Entity, &RigidBody),
        (
            With<lunco_core_session::NetReplicate>,
            // Wheeled vehicles have their own predict path
            // (`maintain_predicted_vehicles`); a cosim-flown vessel is caught by the
            // `NotPredictable` guard below.
            //
            // `MobilityRoot` is the wheeled-vehicle discriminator. A lander/avatar
            // has no mobility root and is not excluded here. The shared marker lives
            // in core so networking does not depend on the mobility implementation.
            Without<lunco_core::MobilityRoot>,
            Without<lunco_core_session::OwnedLocally>,
            // Stamp the eligibility marker at most once (a promoted body carries
            // both `ContactPredictable` and `PredictedDynamic`).
            Without<crate::session::ContactPredictable>,
            // The cosim/server-only guard: a cosim-driven body (Modelica balloon,
            // CosimTarget, …) has forces we can't reproduce locally, so it must
            // never be predicted — it stays a kinematic, snapshot-driven proxy.
            // This is now the SOLE membership guard (the old `SkipContentStamp`
            // runtime-spawn restriction is dropped so authored scene props run
            // live physics too).
            Without<lunco_core_session::NotPredictable>,
        ),
    >,
    // If this peer later POSSESSES the prop, the owned (input-replay) path takes
    // over — drop BOTH the eligibility marker and any live promotion so neither the
    // contact-gate nor the free-body reconciler acts on it.
    q_demote: Query<
        Entity,
        (
            With<crate::session::ContactPredictable>,
            With<lunco_core_session::OwnedLocally>,
        ),
    >,
) {
    if !matches!(*role, lunco_core_session::NetworkRole::Client) {
        return;
    }
    for (e, rb) in q_add.iter() {
        if matches!(*rb, RigidBody::Static) {
            continue; // a static prop has no dynamics worth predicting
        }
        // Mark eligible, but leave it a kinematic proxy: `promote_contacting_proxies`
        // flips it `Dynamic` when an owned body comes near it.
        commands
            .entity(e)
            .try_insert(crate::session::ContactPredictable);
    }
    for e in q_demote.iter() {
        commands.entity(e).remove::<(
            crate::session::ContactPredictable,
            lunco_core_session::PredictedDynamic,
            ContactPredictLinger,
        )>();
    }
}

/// Client Step 4 (`PREDICT_AND_SMOOTH` §5): mark every **remote raycast rover**
/// (a rover you don't possess and don't own) as
/// [`crate::session::ContactPredictable`] — *eligible* for the same transient
/// promotion as a free prop, so it **yields** the moment your owned rover shoves
/// it, then re-syncs.
///
/// Why not immovable proxies: with Step 1 alone a remote rover is a permanent
/// *kinematic* proxy. It can push your owned rover (its velocity enters contact)
/// but never yields to *being* pushed — you'd bounce off an immovable wall while
/// authority shows it moving away. Why not permanently `Dynamic` (the old Step 4):
/// N non-owned Dynamic rovers all free-running local physics against a stale curve
/// drifted then piled into chaos. The fix is the middle path — Dynamic *only while
/// you're touching it* (`promote_contacting_proxies`), one pusher at a time.
///
/// The contact-gate reuses `PredictedDynamic` for the live-promotion state (not a
/// separate marker): every predict-own seam already excludes it (kinematic pin /
/// drive / interpolate), and [`maintain_predicted_dynamic`]'s possession-demote
/// clears both markers when you possess the rover (its input-replay path takes
/// over). Cosim-flown vessels are safe — `tag_cosim_opaque` marks cosim-driven
/// bodies `NotPredictable`, excluded here. Articulated rovers are excluded too
/// (they flip if made single-body Dynamic) and stay pure kinematic proxies.
/// Client-only.
pub fn maintain_predicted_vehicles(
    role: Res<lunco_core_session::NetworkRole>,
    local: Res<lunco_core_session::LocalSession>,
    reg: Res<lunco_core_session::SessionRegistry>,
    mut commands: Commands,
    q_add: Query<
        (Entity, &lunco_core::GlobalEntityId, &RigidBody),
        (
            With<lunco_core_session::NetReplicate>,
            // A wheeled vehicle = a mobility root. The `Without<NotPredictable>` guard below
            // additionally excludes cosim-flown vessels, so this resolves to exactly the
            // locally-simulated rovers. (A lander no longer even reaches this filter: it
            // has no mobility root of its own.)
            With<lunco_core::MobilityRoot>,
            Without<lunco_core_session::OwnedLocally>,
            // Stamp eligibility at most once (a promoted rover carries both).
            Without<crate::session::ContactPredictable>,
            Without<lunco_core_session::NotPredictable>,
            // Articulated (Physical/joint) rovers must NOT be single-body
            // predicted: only the chassis is replicated, so making it Dynamic +
            // reconciling its pose each snapshot while the jointed wheels run
            // free injects joint energy → flip. They stay kinematic proxies
            // (chassis pose forced by snapshots, cannot flip), so they never
            // become contact-eligible. Raycast rovers are single bodies and
            // yield fine when a shove promotes them.
            Without<lunco_core_session::ArticulatedVehicle>,
        ),
    >,
) {
    if !matches!(*role, lunco_core_session::NetworkRole::Client) {
        return;
    }
    for (e, gid, rb) in q_add.iter() {
        if matches!(*rb, RigidBody::Static) {
            continue;
        }
        // NEVER contact-predict a rover THIS session owns: its prediction
        // membership belongs exclusively to Phase A (`maintain_owned_locally`,
        // OwnedLocally + input-replay). Phase A's drive-grace lapses between key
        // taps; without this guard the rover flapped OwnedLocally→PredictedDynamic
        // on every lapse, and the state-reconciler yanked the still-moving rover
        // back to a ~0.2 s-stale snapshot each time — a tap-driven sawtooth jitter
        // with no contact at all. An owned-but-idle rover falls back to the
        // kinematic proxy path (computability rule, Phase A), not to this marker.
        if reg.owns(local.0, gid.get()) {
            continue;
        }
        // Eligible only: stays a kinematic proxy until an owned body comes near it,
        // at which point `promote_contacting_proxies` flips it `Dynamic` to yield.
        commands
            .entity(e)
            .try_insert(crate::session::ContactPredictable);
    }
}

/// Seconds a body stays simulated here after nothing this client drives is
/// near it any more. Contacts chatter: a rolling or bouncing push makes and
/// breaks them, and the body must not change mode with each.
const CONTACT_PREDICT_LINGER: f32 = 0.30;

/// Countdown (seconds) of [`CONTACT_PREDICT_LINGER`] on a body simulated here,
/// started again every tick a body this client drives is near it. Removed
/// together with `PredictedDynamic`. Client-only.
#[derive(Component, Clone, Copy, Debug)]
pub struct ContactPredictLinger(f32);

/// Whether a body this client simulates beside its own goes back to following
/// the host, once nothing this client drives has been near it for
/// [`CONTACT_PREDICT_LINGER`].
///
/// A followed body is shown at the playback time, behind the time it is
/// simulated at here, so a passive prop under way would fall back by its speed
/// times that difference, into the vehicle that follows it: it goes back when
/// it rests on both peers. A vehicle moves by inputs this client does not
/// have, so it goes back at once. So does every body once this client
/// simulates none of its own: nothing then renews [`PredictionStepClock`],
/// and the vehicle it could fall back into is followed as well.
fn hands_back(
    simulating_own: bool,
    driven: bool,
    own: (f64, f64),
    host: Option<(f64, f64)>,
) -> bool {
    !simulating_own || driven || (resting(own) && host.is_none_or(resting))
}

/// Simulate a [`crate::session::ContactPredictable`] proxy here
/// ([`lunco_core_session::PredictedDynamic`], `Dynamic`) from the moment a body
/// this client drives ([`lunco_core_session::OwnedLocally`]) comes near it, and
/// hand it back by [`hands_back`].
///
/// "Near" is a pair in avian's contact graph: the two bounding boxes overlap.
/// The proxy is therefore already dynamic in the step that brings the first
/// contact; a kinematic one would stop the vehicle like a wall for that step.
/// Pairs are read by their **rigid-body** entities, so colliders on child
/// entities count. Only bodies this client drives promote, so a promoted body
/// does not promote a pile behind it.
///
/// A body handed back loses `PredictedDynamic`: `force_kinematic_proxies` pins
/// it `Kinematic` and `drive_kinematic_proxies` takes it to the host's curve.
/// Registered in `Update` before `force_kinematic_proxies`, whose pass reads
/// the marker in the same frame. Client-only.
pub fn promote_contacting_proxies(
    role: Res<lunco_core_session::NetworkRole>,
    time: Res<Time>,
    contacts: Res<ContactGraph>,
    buffers: Res<InterpBuffers>,
    q_owned: Query<(), With<lunco_core_session::OwnedLocally>>,
    q_eligible: Query<
        (),
        (
            With<crate::session::ContactPredictable>,
            Without<lunco_core::SimulationObjectPaused>,
        ),
    >,
    mut q_promoted: Query<
        (
            Entity,
            &lunco_core::GlobalEntityId,
            &LinearVelocity,
            &AngularVelocity,
            Has<avian3d::prelude::Sleeping>,
            Has<lunco_core::MobilityRoot>,
            Has<lunco_core::SimulationObjectPaused>,
            &mut ContactPredictLinger,
        ),
        With<lunco_core_session::PredictedDynamic>,
    >,
    mut commands: Commands,
) {
    if !matches!(*role, lunco_core_session::NetworkRole::Client) {
        return;
    }
    // Which eligible proxies is a body this client drives near?
    let mut near: HashSet<Entity> = HashSet::new();
    for pair in contacts.iter_active().chain(contacts.iter_sleeping()) {
        let (Some(b1), Some(b2)) = (pair.body1, pair.body2) else {
            continue;
        };
        if q_owned.contains(b1) && q_eligible.contains(b2) {
            near.insert(b2);
        } else if q_owned.contains(b2) && q_eligible.contains(b1) {
            near.insert(b1);
        }
    }

    // Bodies already simulated here. The entries consumed from `near` leave
    // the fresh promotions, so `RigidBody::Dynamic` is not inserted again on a
    // body that has it.
    let simulating_own = !q_owned.is_empty();
    let dt = time.delta_secs();
    for (e, gid, linear, angular, sleeping, driven, paused, mut linger) in q_promoted.iter_mut() {
        let still_near = near.remove(&e);
        if paused {
            commands
                .entity(e)
                .remove::<(lunco_core_session::PredictedDynamic, ContactPredictLinger)>();
            continue;
        }
        if still_near {
            linger.0 = CONTACT_PREDICT_LINGER;
            continue;
        }
        linger.0 = (linger.0 - dt).max(0.0);
        if linger.0 > 0.0 {
            continue;
        }
        let own = if sleeping {
            (0.0, 0.0)
        } else {
            (f64::from(linear.0.length()), f64::from(angular.0.length()))
        };
        let host = buffers
            .0
            .get(&gid.get())
            .and_then(|buffer| buffer.back())
            .map(|sample| (sample.lv.length(), sample.av.length()));
        if hands_back(simulating_own, driven, own, host) {
            commands
                .entity(e)
                .remove::<(lunco_core_session::PredictedDynamic, ContactPredictLinger)>();
        }
    }

    for e in near {
        commands.entity(e).try_insert((
            lunco_core_session::PredictedDynamic,
            RigidBody::Dynamic,
            ContactPredictLinger(CONTACT_PREDICT_LINGER),
        ));
    }
}

/// Reconcile the bodies this client simulates beside its own
/// ([`lunco_core_session::PredictedDynamic`]: a prop its vehicle pushes, a
/// remote vehicle it bumps).
///
/// Such a body lives on the same timeline as the vehicle that pushes it, ahead
/// of the host by the input lead, so a snapshot is compared with the state this
/// client predicted for the snapshot's instant: the step
/// [`PredictionStepClock`] assigns to it. The error at that instant is the
/// prediction error; it is applied to the present pose and velocity and to the
/// recorded history, by the rule of the driven vehicle
/// ([`crate::reconcile_decision`]). Compared with the host's present or
/// displayed state instead, the host's body would still be at rest when the
/// client's vehicle already pushes it, and the correction would hold it
/// against the push.
///
/// A snapshot from before the body was simulated here has no predicted state
/// and is not compared; nor is any before the host has acknowledged an input.
/// `FixedPostUpdate` after avian writeback and after
/// [`reconcile_owned_prediction`]; no-op on host/standalone.
pub fn reconcile_predicted_dynamic(
    role: Res<lunco_core_session::NetworkRole>,
    status: Res<lunco_core_session::NetStatus>,
    buffers: Res<InterpBuffers>,
    timeline: Res<lunco_core_runtime::SimulationTimeline>,
    step_clock: Res<PredictionStepClock>,
    mut log: ResMut<FreePredictedStateLog>,
    // Desync detection (review N3): free predicted bodies feed the same gauge as the
    // owned rover, so a drifting prop is observable.
    mut divergence: ResMut<crate::session::DivergenceStats>,
    mut q: Query<
        (
            Entity,
            &lunco_core::GlobalEntityId,
            &mut Position,
            &mut Rotation,
            &mut LinearVelocity,
            &mut AngularVelocity,
            Option<&mut PendingCorrection>,
        ),
        With<lunco_core_session::PredictedDynamic>,
    >,
    mut commands: Commands,
) {
    if !matches!(*role, lunco_core_session::NetworkRole::Client) {
        return;
    }
    if !status.connected {
        return; // host lost: local physics only
    }
    let params = crate::ReconcileParams::default();
    for (e, gid, mut pos, mut rot, mut lin, mut ang, pending) in &mut q {
        let g = gid.get();
        let Some(sample) = buffers.0.get(&g).and_then(|buffer| buffer.back()) else {
            continue;
        };
        let Some(entry) = log.0.get_mut(&g) else {
            continue; // no step simulated here yet
        };
        if entry
            .last_sample
            .is_some_and(|handled| sample.gen_t <= handled)
        {
            continue; // already handled this snapshot
        }
        entry.last_sample = Some(sample.gen_t);
        let Some(step) = step_clock.step_at(sample.gen_t, timeline.secs_per_tick()) else {
            continue;
        };
        while entry.ring.front().is_some_and(|state| state.step < step) {
            entry.ring.pop_front();
        }
        let Some(predicted) = entry
            .ring
            .front()
            .copied()
            .filter(|state| state.step == step)
        else {
            continue; // from before the body was simulated here
        };

        // The decision works on the error itself: the positions are f64 and
        // only their difference is narrowed.
        let error = sample.pos_world.0 - predicted.pos;
        let decision = crate::reconcile_decision(
            Vec3::ZERO,
            predicted.rot,
            Vec3::ZERO,
            rot.0,
            error.as_vec3(),
            sample.rot,
            sample.lv.length() as f32,
            params,
        );
        let err_m = error.length() as f32;
        trace!(
            "[reconcile-free] gid={g:x} step={step} err_mm={:.1} verr_mm_s={:.1} \
             host_speed={:.4} err_xyz_mm={:.1?} verr_xyz_mm_s={:.1?} {decision:?}",
            err_m * 1000.0,
            (sample.lv - predicted.lv).length() * 1000.0,
            sample.lv.length(),
            error * 1000.0,
            (sample.lv - predicted.lv) * 1000.0,
        );
        if divergence.observe(g, crate::session::PredictionKind::Free, err_m) {
            warn!(
                "[desync] free predicted gid={g:x} diverging: {err_m:.2} m from the host at \
                 the same instant for {} consecutive snapshots",
                divergence.warn_streak,
            );
        }
        match decision {
            crate::Reconciliation::InSync => {}
            // Parked as a residual that `drain_pending_corrections` applies a
            // little per fixed tick, as for the driven vehicle.
            crate::Reconciliation::Correct {
                pos: dpos,
                rot: new_rot,
            } => {
                let drot = (new_rot * rot.0.inverse()).normalize();
                match pending {
                    Some(mut pending) => {
                        pending.pos += dpos;
                        pending.rot = (drot * pending.rot).normalize();
                    }
                    None => {
                        commands.entity(e).try_insert(PendingCorrection {
                            pos: dpos,
                            rot: drot,
                        });
                    }
                }
                let blend = f64::from(params.blend);
                let dlv = (sample.lv - predicted.lv) * blend;
                let dav = (sample.av - predicted.av) * blend;
                lin.0 = (lin.0.as_dvec3() + dlv).as_vec3();
                ang.0 = (ang.0.as_dvec3() + dav).as_vec3();
                entry.shift(dpos.as_dvec3(), drot, dlv, dav);
            }
            // Gross desync: the whole error at once, pose and velocity, and
            // the history starts over.
            crate::Reconciliation::Snap { .. } => {
                divergence.note_rebaseline(g);
                debug!("[desync] free predicted gid={g:x} REBASELINED ({err_m:.1} m)");
                let drot = (sample.rot * predicted.rot.inverse()).normalize();
                pos.0 += error;
                rot.0 = (drot * rot.0).normalize();
                lin.0 = (lin.0.as_dvec3() + sample.lv - predicted.lv).as_vec3();
                ang.0 = (ang.0.as_dvec3() + sample.av - predicted.av).as_vec3();
                if let Some(mut pending) = pending {
                    *pending = PendingCorrection::default();
                }
                entry.ring.clear();
            }
        }
    }
}

// Step 2 (revised): the residual reconcile correction, drained in **physics
// space** a tick at a time by `drain_pending_corrections`. The TYPE lives in
// `crate::session` (review C7 — this crate is its only producer AND consumer;
// see the A6 history on the type for why it once sat in lunco-core). The
// rationale for parking a correction instead of writing `Transform` is on the
// type. Frame note (P8): `PendingCorrection::pos` is a world-metres **delta**,
// not a point — frame-free by construction, so it deliberately stays a bare `Vec3`.
use crate::session::PendingCorrection;

/// Time-constant (s) for draining a pending correction: ~63% applied per
/// `CORRECTION_TAU`, ≈ fully in ~3×. Long enough to be invisible, short enough to
/// converge well before the next ack lands.
const CORRECTION_TAU: f64 = 0.12;

/// Per-tick cap on the drained position nudge (m). 2.5 cm at 64 Hz = up to
/// 1.6 m/s of correction capacity — far above the measured ~0.15 m/s divergence —
/// while each individual nudge stays far too small to disturb a contact.
const CORRECTION_MAX_POS_PER_TICK: f64 = 0.025;

/// Per-tick cap on the drained rotation nudge (rad, ~0.9°/tick ≈ 57°/s capacity).
const CORRECTION_MAX_ROT_PER_TICK: f64 = 0.016;

// `PendingCorrection::is_negligible` remains in this networking session module
// with the type (review A6) — an inherent impl must live in the type's own crate.

/// Drain each body's [`PendingCorrection`] into its avian `Position`/`Rotation`
/// in small per-tick steps (exp toward zero residual, hard per-tick caps).
/// `FixedUpdate` — the nudge flows through this tick's solve + writeback, so
/// `bevy_transform_interpolation` eases it at render rate like any other motion.
///
/// A vehicle moves as one: the links this peer simulates below a corrected body
/// take the same step about that body. A step given to the chassis alone is
/// taken back by its joints while the wheels hold the ground.
pub fn drain_pending_corrections(
    mut commands: Commands,
    mut q: Query<(Entity, &mut Position, &mut Rotation, &mut PendingCorrection)>,
    mut q_links: Query<
        (Entity, &mut Position, &mut Rotation),
        (
            With<lunco_core_session::ArticulatedLink>,
            With<lunco_core_session::OwnedLocally>,
            Without<PendingCorrection>,
        ),
    >,
    q_parents: Query<&ChildOf>,
    timeline: Res<lunco_core_runtime::SimulationTimeline>,
    mut corrected: MessageWriter<lunco_core_session::BodyPoseCorrected>,
) {
    let frac = 1.0 - (-timeline.secs_per_tick() / CORRECTION_TAU).exp(); // per-tick drain fraction
    // Corrected body → the pivot it turned about, its translation and its turn.
    let mut moved = HashMap::new();
    for (e, mut pos, mut rot, mut pc) in q.iter_mut() {
        if pc.is_negligible() {
            commands.entity(e).remove::<PendingCorrection>();
            continue;
        }
        let pivot = pos.0;
        // Position: take `frac` of the residual, capped.
        let mut step = pc.pos.as_dvec3() * frac;
        let len = step.length();
        if len > CORRECTION_MAX_POS_PER_TICK {
            step *= CORRECTION_MAX_POS_PER_TICK / len;
        }
        pos.0 += step;
        pc.pos -= step.as_vec3();

        // Rotation: slerp a capped fraction of the residual toward identity.
        let angle = pc.rot.angle_between(Quat::IDENTITY) as f64;
        let turn = if angle > 1e-5 {
            let take = (frac * angle).min(CORRECTION_MAX_ROT_PER_TICK) / angle; // fraction of residual
            let applied = Quat::IDENTITY.slerp(pc.rot, take as f32);
            rot.0 = applied * rot.0;
            pc.rot = (applied.inverse() * pc.rot).normalize();
            applied
        } else {
            pc.rot = Quat::IDENTITY;
            Quat::IDENTITY
        };
        moved.insert(e, (pivot, step, turn));
        corrected.write(lunco_core_session::BodyPoseCorrected { body: e });
    }
    if moved.is_empty() {
        return;
    }
    for (link, mut pos, mut rot) in q_links.iter_mut() {
        let Some(&(pivot, step, turn)) = q_parents
            .iter_ancestors(link)
            .find_map(|ancestor| moved.get(&ancestor))
        else {
            continue;
        };
        pos.0 = pivot + step + turn.as_dquat() * (pos.0 - pivot);
        rot.0 = turn * rot.0;
    }
}

/// Server-authoritative state sync: tag the scene's **top-level dynamic /
/// kinematic** physics bodies (the cosim balloons, the cosim target, free
/// cubes, rover chassis) as [`NetReplicate`] so they ride the snapshot channel.
///
/// Runs on BOTH peers and keys off deterministic USD identity — the same prim
/// derives the same `GlobalEntityId` on host and client (`Provenance::Content`),
/// so each peer tags the same set with no coordination. On the host they become
/// snapshot SOURCES (`gather_snapshot`); on the client `force_kinematic_proxies`
/// pins them kinematic and `apply_incoming_snapshots` drives them. Single-player
/// (`Standalone`) tags them too but nothing serializes — harmless.
///
/// The membership DECISION is declarative, derived from USD at load
/// (`lunco-usd-sim`'s `process_usd_sim_prims` → `derive`/`net_override_markers`):
/// structural markers (`ArticulatedVehicle`/`ArticulatedLink`) and any opt-out
/// (`NetExcluded`) / opacity (`NotPredictable`) come from the USD joint graph +
/// `lunco:net:*` attributes. This system only **applies the default**: every
/// non-static rigid body replicates unless USD excluded it. See
/// `crates/lunco-networking/USD_REPLICATION_POLICY.md`.
///
/// Why a re-asserting Update pass and not a one-shot at load: the avian `RigidBody`
/// component materialises a frame or more AFTER the USD prim entity exists (the
/// rover's cosim/flight-software re-inserts a `Dynamic` body after the asset loads —
/// see the `force_kinematic_proxies` note). Keying on the live `RigidBody` here, each
/// frame, catches it whenever it lands; `Without<NetReplicate>` makes the steady
/// state a no-op.
///
/// Excludes:
/// - **static** colliders (the ground) — never move;
/// - **runtime spawns** (`SkipContentStamp`) — already tagged at spawn time;
/// - **USD opt-outs** (`NetExcluded`) — `lunco:net:replicate = false` / `authority = "local"`,
///   and every vehicle wheel: the client places a followed vehicle's wheel on the
///   replicated body that carries it and derives the displayed roll, saving ~4
///   wheel poses/tick/rover. See `lunco-usd-sim::reconstruct_proxy_wheels` and
///   USD_REPLICATION_POLICY.md.
pub fn apply_net_replication(
    mut commands: Commands,
    q_candidates: Query<
        (Entity, &RigidBody),
        (
            With<lunco_core::GlobalEntityId>,
            Without<lunco_core_session::NetReplicate>,
            Without<lunco_core_session::NetExcluded>,
            Without<lunco_core_session::SkipContentStamp>,
        ),
    >,
) {
    for (e, rb) in q_candidates.iter() {
        if matches!(*rb, RigidBody::Static) {
            continue;
        }
        commands
            .entity(e)
            .try_insert(lunco_core_session::NetReplicate);
    }
}

/// Prediction-owned state for a mounted scene or transport connection.
#[derive(bevy::ecs::system::SystemParam)]
pub struct PredictionStateLifecycle<'w> {
    buffers: Option<ResMut<'w, InterpBuffers>>,
    predicted: Option<ResMut<'w, PredictedStateLog>>,
    assembly: Option<ResMut<'w, AssemblyHistory>>,
    clock: Option<ResMut<'w, ProxyPlaybackClock>>,
    visual: Option<ResMut<'w, VisualLeadState>>,
    divergence: Option<ResMut<'w, crate::session::DivergenceStats>>,
    input_lead: Option<ResMut<'w, InputLead>>,
    step_clock: Option<ResMut<'w, PredictionStepClock>>,
    free_predicted: Option<ResMut<'w, FreePredictedStateLog>>,
    host_paused: Option<ResMut<'w, crate::session::HostPausedSystems>>,
    wheel_spins: Option<ResMut<'w, crate::wheel_spin::WheelSpinBuffers>>,
    broken_joints: Option<ResMut<'w, crate::session::HostBrokenJoints>>,
}
impl PredictionStateLifecycle<'_> {
    /// Take the wheel rates the host had at `host_secs`, as `(gid, rad/s)`.
    pub fn adopt_wheel_spins(
        &mut self,
        host_secs: f64,
        spins: impl IntoIterator<Item = (u64, f64)>,
    ) {
        if let Some(value) = self.wheel_spins.as_mut() {
            for (gid, rate) in spins {
                value.report(gid, host_secs, rate);
            }
        }
    }

    /// Take the host's list of paused systems for [`mirror_host_pauses`].
    pub fn adopt_host_pauses(&mut self, systems: Vec<crate::session::HostPausedSystem>) {
        if let Some(value) = self.host_paused.as_mut() {
            value.0 = systems;
        }
    }

    /// Take the host's list of broken joints for [`mirror_host_broken_joints`].
    pub fn adopt_host_broken_joints(&mut self, joints: Vec<u64>) {
        if let Some(value) = self.broken_joints.as_mut() {
            value.0 = joints;
        }
    }

    /// Drop what the host said for good about its scene, because this client
    /// leaves that scene. [`Self::reset`] keeps it: the host does not repeat it
    /// when the client reloads the same scene.
    pub fn forget_host_verdicts(&mut self) {
        self.adopt_host_pauses(Vec::new());
        self.adopt_host_broken_joints(Vec::new());
    }

    pub fn reset(&mut self) {
        if let Some(value) = self.buffers.as_mut() {
            value.0.clear();
        }
        if let Some(value) = self.wheel_spins.as_mut() {
            value.clear();
        }
        if let Some(value) = self.predicted.as_mut() {
            value.0.clear();
        }
        if let Some(value) = self.assembly.as_mut() {
            value.0.clear();
        }
        if let Some(value) = self.clock.as_mut() {
            **value = ProxyPlaybackClock::default();
        }
        if let Some(value) = self.visual.as_mut() {
            value.0.clear();
        }
        if let Some(value) = self.divergence.as_mut() {
            value.bodies.clear();
        }
        if let Some(value) = self.input_lead.as_mut() {
            **value = InputLead::default();
        }
        if let Some(value) = self.step_clock.as_mut() {
            **value = PredictionStepClock::default();
        }
        if let Some(value) = self.free_predicted.as_mut() {
            value.0.clear();
        }
        if let Some(value) = self.host_paused.as_mut() {
            value.0.clear();
        }
    }
}
fn reset_prediction_scene(
    mut state: PredictionStateLifecycle,
    snapshots: Option<ResMut<crate::session::IncomingSnapshots>>,
) {
    state.reset();
    if let Some(mut snapshots) = snapshots {
        snapshots.0.clear();
    }
}

/// Plugin that owns the client-netcode half of what `SpawnCommandPlugin` used to
/// register: snapshot ingest + interpolation, kinematic proxy driving, owned-rover
/// prediction / reconciliation / rollback, and correction smoothing.
///
/// `SpawnCommandPlugin` in `lunco-scene-commands` owns `apply_replicated_spawns`,
/// the first system of the netcode pipeline, because it instantiates from the
/// shared spawn catalog. The relative order is expressed via
/// [`lunco_core_runtime::NetcodeSet`]: scene-edit puts its system in
/// `NetcodeSet::InstantiateSpawns`, and everything here runs in `NetcodeSet::Predict`,
/// configured `.after()` it below. The internal order of the rest of the chain is
/// unchanged.
pub struct NetcodePredictionPlugin;

impl Plugin for NetcodePredictionPlugin {
    fn build(&self, app: &mut App) {
        // `SetVisualLead` — the one `#[Command]` this module owns. Registered the
        // same way every other command in this crate is (`register_commands!` →
        // `register_all_commands`), so the type lands in the registry alongside its
        // observer and stays reachable from the HTTP API / rhai / `discover_schema`.
        register_all_commands(app);
        // Render-lead visual prediction: live tunables + the per-gid eased
        // offsets they drive. Resources only — `SetVisualLead` itself is a
        // `#[Command]` like any other and comes in via `register_all_commands`.
        app.add_systems(lunco_core::SceneTeardown, reset_prediction_scene);
        app.init_resource::<VisualLeadSettings>();
        app.init_resource::<VisualLeadState>();
        app.init_resource::<InterpBuffers>();
        app.init_resource::<crate::wheel_spin::WheelSpinBuffers>();
        app.init_resource::<PredictedStateLog>();
        app.init_resource::<PredictionStep>();
        app.init_resource::<InputLead>();
        app.init_resource::<PredictionStepClock>();
        app.init_resource::<FreePredictedStateLog>();
        app.init_resource::<crate::session::HostPausedSystems>();
        app.init_resource::<crate::session::HostBrokenJoints>();
        app.init_resource::<lunco_physics::JudgesStructure>();
        app.add_systems(
            PreUpdate,
            bind_structural_judgement
                .run_if(resource_exists_and_changed::<lunco_core_session::NetworkRole>),
        );
        app.init_resource::<ProxyPlaybackClock>();
        // Wire-fed session state this plugin consumes. Only this crate touches
        // these resources, so they remain in the networking adapter.
        // Also initialized by `shared::build_networking` for the wire boot;
        // repeated here so the plugin stands alone (tests, net_smoke-style bins).
        app.init_resource::<crate::session::IncomingSnapshots>();
        app.init_resource::<crate::session::DivergenceStats>();
        // The netcode `Update` pipeline spans the scene-command and networking
        // packages: scene commands instantiate replicated spawns first, then
        // this package runs prediction through the shared set relation.
        app.configure_sets(
            Update,
            lunco_core_runtime::NetcodeSet::Predict
                .after(lunco_core_runtime::NetcodeSet::InstantiateSpawns),
        );
        // Networking: instantiate host-replicated spawns, buffer + interpolate
        // proxies from snapshots, and keep proxies kinematic. All no-op in
        // single-player. Order matters:
        // - `maintain_owned_locally` classifies my possessed rover BEFORE the
        //   interpolate / kinematic-pin systems read the `OwnedLocally` marker;
        // - `ingest_snapshots` before `interpolate_proxies` so the freshest
        //   sample is available the same frame it arrives;
        // - `correct_owned_prediction` AFTER `force_kinematic_proxies` so the
        //   smooth correction it writes to the owned (Dynamic) body isn't
        //   clobbered the same frame.
        // Kept in `Update`: the snapshot ingest reads what `drain_wire_inbox`
        // produces, which rides the lightyear ferry (also Update). Smoothness under
        // a render-throttled sender does NOT come from rescheduling these — it comes
        // from `gather_snapshot` generating tick-stamped snapshots at a steady 20 Hz
        // in `FixedUpdate` and `interpolate_proxies` playing them back in tick-space.
        app.add_systems(
            Update,
            (
                // Before the prediction membership below, which leaves a
                // paused body to the host.
                mirror_host_pauses,
                mirror_host_broken_joints,
                maintain_owned_locally,
                // Mirror the root's `OwnedLocally` onto the owned vehicle's links
                // so the rover you drive runs local physics on every body. After
                // `maintain_owned_locally` so it reads the freshly-set root
                // marker; before the kinematic-pin systems.
                propagate_owned_to_links,
                // Phase B: classify free predicted props BEFORE the interpolate /
                // kinematic-pin systems read the `PredictedDynamic` marker.
                maintain_predicted_dynamic,
                // Step 4: mark remote raycast rovers contact-eligible (like props),
                // so they yield to your push. After maintain_predicted_dynamic so the
                // possession-demote ordering is stable.
                maintain_predicted_vehicles,
                // Contact-gate: promote an eligible proxy to Dynamic when an
                // owned body comes near it and hand it back afterwards. MUST run before
                // force_kinematic_proxies so the chain's sync point applies the
                // promote/demote before the kinematic-pin pass reads the marker.
                promote_contacting_proxies,
                ingest_snapshots,
                interpolate_proxies,
                force_kinematic_proxies,
                apply_net_replication,
                // L1: drop the interp ring of any proxy despawned this frame so the
                // map doesn't leak per gid and a re-entering gid can't replay stale
                // pre-exit samples. RemovedComponents-driven, order-independent.
                prune_interp_buffers_on_despawn,
            )
                .chain()
                .in_set(lunco_core_runtime::NetcodeSet::Predict),
        );
        app.add_observer(simulate_on_committed_control);
        app.add_observer(solve_joints_of_simulated_body);
        app.add_systems(
            FixedPostUpdate,
            hold_followed_joints
                .before(PhysicsSystems::First)
                .run_if(resource_equals(lunco_core_session::NetworkRole::Client))
                .run_if(lunco_core_runtime::not_rolling_back),
        );
        // Step 1: velocity-drive kinematic RigidBody proxies toward the snapshot
        // curve in `FixedUpdate`, so it runs BEFORE avian's solver step
        // (`FixedPostUpdate`) and the commanded velocity enters this tick's contact
        // resolution. Reads `InterpBuffers` (filled by `ingest_snapshots` in the
        // prior frame's `Update` — one-frame latency, absorbed by `INTERP_DELAY`)
        // and is the sole advance site for `ProxyPlaybackClock`. No-op on
        // host/standalone (guards on `NetworkRole::Client`).
        app.add_systems(
            FixedUpdate,
            (
                drive_kinematic_proxies,
                crate::wheel_spin::show_replicated_wheel_spin,
            )
                .chain()
                .run_if(lunco_core_runtime::not_rolling_back),
        );
        app.add_systems(
            Update,
            settle_proxies_while_stopped
                .after(ingest_snapshots)
                .before(interpolate_proxies)
                .run_if(resource_equals(lunco_core_session::NetworkRole::Client))
                .run_if(not(lunco_time::simulation_is_running)),
        );
        // HOST: apply one buffered client input per fixed tick BEFORE the drive
        // reads the ports, so the host steps the client's input sequence in lockstep
        // (the divergence fix behind proper prediction+reconciliation).
        app.add_systems(
            FixedUpdate,
            apply_buffered_client_inputs
                .after(lunco_core_runtime::SimTickSet)
                .after(lunco_core_session::SessionInputCommitSet)
                .before(lunco_core_runtime::ControlDacSet)
                .run_if(lunco_core_runtime::not_rolling_back),
        );
        // Visual prediction (`LUNCO_VISUAL_PREDICT=1`): lead the owned rover's
        // RENDERED pose in `Last` — after ALL transform propagation (incl.
        // big_space), before render extraction — so physics stays authoritative
        // while the visual anticipates. No-op unless the mode is on.
        app.add_systems(Last, lead_owned_rover_render);
        // Input-replay reconciliation (D2), in LOCKSTEP with physics —
        // `FixedPostUpdate` AFTER avian's writeback. `reconcile_owned_prediction` folds
        // in the authoritative ack (no-op in the common case → no rubber-band),
        // then `record_predicted_state` records this tick's pose keyed by the input
        // seq, so the NEXT ack can be compared apples-to-apples. Order matters:
        // reconcile first (may correct), then record the resulting pose.
        // `reconcile_owned_prediction` is the BLEND corrector. Under `LUNCO_ROLLBACK=1`
        // it is replaced wholesale by `rollback_owned_prediction` — running both would
        // have them fight over the same body (the blend nudging a trajectory that
        // rollback has already re-derived exactly).
        app.add_systems(
            FixedPostUpdate,
            (
                reconcile_owned_prediction.run_if(|| !rollback_enabled()),
                // The bodies simulated beside the driven one, on the step
                // clock the reconcile above has just set.
                reconcile_predicted_dynamic,
                record_predicted_state,
                record_free_predicted_state,
                forget_step_clock_when_following,
                // Rollback's rewind target: the full assembly (chassis + every wheel),
                // because the wire replicates the chassis only.
                record_assembly_state,
            )
                .chain()
                .after(PhysicsSystems::Writeback)
                .run_if(lunco_core_runtime::not_rolling_back),
        );
        // Deterministic rollback. `Update`, after `ingest_snapshots` has landed the
        // freshest ack — and necessarily OUTSIDE the fixed loop, since it runs
        // schedules (`RollbackReplay` + `PhysicsSchedule`) itself, which is impossible
        // re-entrantly from within `FixedMain`. No-op unless `LUNCO_ROLLBACK=1`.
        app.init_resource::<AssemblyHistory>();
        app.add_systems(Update, rollback_owned_prediction.after(ingest_snapshots));
        // Step 2 (revised) correction smoothing: reconcilers PARK their correction
        // in `PendingCorrection`; this drain applies it to the physics pose a few
        // cm/deg per fixed tick, BEFORE the solve, so writeback + avian's
        // transform-interpolation render it smoothly. Game code never writes
        // `Transform` (which resets `bevy_transform_interpolation`'s easing — the
        // cause of the hold-the-key client jitter). It runs before the actuation
        // systems, which read `BodyPoseCorrected` in the same step.
        app.add_systems(
            FixedUpdate,
            drain_pending_corrections
                .before(lunco_core_runtime::ControlDacSet)
                .run_if(lunco_core_runtime::not_rolling_back),
        );
    }
}

// Generates `register_all_commands(app)` — every `#[Command]` this module owns,
// each wired type + observer together.
register_commands!(on_set_visual_lead);

#[cfg(test)]
mod tests {
    #[test]
    fn replay_rejects_unrepresentable_state_before_writing_any_body() {
        use super::*;
        let mut world = World::new();
        world.init_resource::<lunco_core::RuntimeFaults>();
        world.init_resource::<lunco_physics::PhysicsHolds>();
        let bodies = [0.0, 1.0].map(|x| {
            world
                .spawn((
                    Position(DVec3::X * x),
                    Rotation(Quat::IDENTITY),
                    LinearVelocity(Vec3::ZERO),
                    AngularVelocity(Vec3::ZERO),
                ))
                .id()
        });
        let state = RbState {
            pos: DVec3::X * 5.0,
            rot: DQuat::IDENTITY,
            lv: DVec3::ZERO,
            av: DVec3::ZERO,
        };
        assert!(!apply_states(
            &mut world,
            &[
                (bodies[0], state),
                (
                    bodies[1],
                    RbState {
                        lv: DVec3::splat(f64::MAX),
                        ..state
                    }
                )
            ]
        ));
        for (body, x) in bodies.into_iter().zip([0.0, 1.0]) {
            assert_eq!(world.get::<Position>(body).unwrap().0, DVec3::X * x);
        }
        assert!(world.resource::<lunco_core::RuntimeFaults>().active());
        assert!(world.resource::<lunco_physics::PhysicsHolds>().is_held());
    }

    use super::{PREDICT_GRACE_TICKS, predicts_locally};
    use bevy::prelude::*;
    use lunco_core_session::{BufferedClientInputs, NetworkRole};

    // Phase A: prediction membership = ownership ∧ recent local input.
    #[test]
    fn not_owned_never_predicts() {
        // Even with fresh input, a body this peer does not own is never predicted.
        assert!(!predicts_locally(false, 100, 100, PREDICT_GRACE_TICKS));
    }

    #[test]
    fn owned_but_never_driven_interpolates() {
        // The bug case: possessed (owned) but `last_active=0` (never driven by us,
        // e.g. it's being pushed by another rover) → NOT predicted → interpolated.
        assert!(!predicts_locally(true, 0, 1_000, PREDICT_GRACE_TICKS));
    }

    #[test]
    fn owned_and_actively_driving_predicts() {
        // Driven this very tick, and anywhere inside the grace window.
        assert!(predicts_locally(true, 1_000, 1_000, PREDICT_GRACE_TICKS));
        assert!(predicts_locally(
            true,
            1_000,
            1_000 + PREDICT_GRACE_TICKS,
            PREDICT_GRACE_TICKS
        ));
    }

    #[test]
    fn owned_idle_past_grace_falls_back_to_interpolation() {
        // One tick past the grace window → demote to proxy/interpolation.
        assert!(!predicts_locally(
            true,
            1_000,
            1_001 + PREDICT_GRACE_TICKS,
            PREDICT_GRACE_TICKS
        ));
    }

    #[test]
    fn tick_reset_does_not_falsely_predict() {
        // `saturating_sub` guards a client SimTick that jumped backwards (clock
        // discontinuity): now < last_active must not underflow into a huge value
        // that reads as "recent". It clamps to 0 → treated as just-driven, which
        // is the safe/benign direction (predict, then the next real input resets).
        assert!(predicts_locally(true, 1_000, 5, PREDICT_GRACE_TICKS));
    }

    #[derive(Resource, Default)]
    struct AppliedTargets(Vec<u64>);

    const PRODUCER: lunco_command_contracts::SessionId = lunco_command_contracts::SessionId(7);

    /// A host whose port backend records the target of every committed write.
    fn consumer_app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(lunco_cosim::CoSimPlugin);
        app.insert_resource(NetworkRole::Host)
            .init_resource::<BufferedClientInputs>()
            .init_resource::<lunco_core_session::AppliedInputSeq>()
            .init_resource::<lunco_core_session::SessionRegistry>()
            .init_resource::<lunco_api::registry::ApiEntityRegistry>()
            .init_resource::<lunco_port_core::ports::PortRegistry>()
            .init_resource::<lunco_port_core::ports::PortTopologyRevision>()
            .init_resource::<lunco_cosim_core::PortHolds>()
            .init_resource::<lunco_cosim_core::CosimDiagnostics>()
            .init_resource::<lunco_core::RuntimeFaults>()
            .init_resource::<lunco_physics::PhysicsHolds>()
            .init_resource::<lunco_core_runtime::SimTick>()
            .init_resource::<AppliedTargets>();
        app.world_mut()
            .resource_mut::<lunco_port_core::ports::PortRegistry>()
            .register(lunco_port_core::ports::PortBackend {
                list_entities: |_, _| {},
                topology_key: |_, _| 0,
                declare_ports: |world, entity, out| {
                    if world.get::<lunco_core::GlobalEntityId>(entity).is_some() {
                        out.declare("frame", lunco_port_core::ports::PortDirection::In, Some(0));
                    }
                },
                metadata: |_, _, _, direction, _| {
                    lunco_port_core::ports::PortMetadata::scalar(
                        direction,
                        None,
                        None,
                        None,
                        "prediction test backend",
                        "test owner",
                        true,
                        None,
                    )
                },
                read_output: |_, _, _| None,
                read_input: |_, _, _| None,
                initial_expression: None,
                read_slot: None,
                read_input_slot: None,
                write_slot: Some(|world, entity, _, _| {
                    let gid = world
                        .get::<lunco_core::GlobalEntityId>(entity)
                        .unwrap()
                        .get();
                    world.resource_mut::<AppliedTargets>().0.push(gid);
                }),
            });
        app.add_systems(
            FixedFirst,
            (
                |mut tick: ResMut<lunco_core_runtime::SimTick>| tick.0 += 1,
                super::apply_buffered_client_inputs,
            )
                .chain(),
        );
        app
    }

    fn spawn_owned_endpoint(app: &mut App, gid: u64) {
        let entity = app
            .world_mut()
            .spawn(lunco_core::GlobalEntityId::from_raw(gid))
            .id();
        app.world_mut()
            .resource_mut::<lunco_api::registry::ApiEntityRegistry>()
            .assign(entity, lunco_core::GlobalEntityId::from_raw(gid));
        app.world_mut()
            .resource_mut::<lunco_core_session::SessionRegistry>()
            .claim(PRODUCER, gid)
            .unwrap();
    }

    /// Queue one write whose producer tick equals its sequence.
    fn push_write(app: &mut App, gid: u64, seq: u32) -> Result<(), String> {
        push_write_at(app, gid, seq, u64::from(seq))
    }

    fn push_write_at(app: &mut App, gid: u64, seq: u32, tick: u64) -> Result<(), String> {
        app.world_mut().resource_mut::<BufferedClientInputs>().push(
            gid,
            lunco_core_session::InputFrame {
                seq,
                tick,
                producer: PRODUCER,
                action: lunco_core_session::PortControlAction::Writes(vec![(
                    "frame".into(),
                    gid as f64,
                )]),
                control_levels: Vec::new(),
                input_values: Vec::new(),
            },
        )
    }

    #[test]
    fn buffered_control_frames_commit_in_stable_target_order_once() {
        let mut app = consumer_app();
        for gid in [30, 10, 20, 5] {
            spawn_owned_endpoint(&mut app, gid);
            push_write(&mut app, gid, 1).unwrap();
        }
        app.world_mut().run_schedule(FixedFirst);
        assert_eq!(app.world().resource::<AppliedTargets>().0, [5, 10, 20, 30]);
        for gid in [5, 10, 20, 30] {
            assert_eq!(
                app.world()
                    .resource::<lunco_core_session::AppliedInputSeq>()
                    .ack(gid),
                1
            );
        }
        app.world_mut().run_schedule(FixedFirst);
        assert_eq!(
            app.world().resource::<AppliedTargets>().0,
            [5, 10, 20, 30],
            "held values are not replayed by the network queue"
        );
    }

    /// The host takes an action as many ticks after the previous one as its
    /// producer ran between the two.
    #[test]
    fn an_action_waits_for_its_producers_spacing() {
        let mut app = consumer_app();
        spawn_owned_endpoint(&mut app, 10);
        push_write_at(&mut app, 10, 1, 100).unwrap();
        push_write_at(&mut app, 10, 2, 103).unwrap();
        let applied = |app: &mut App| {
            app.world_mut().run_schedule(FixedFirst);
            app.world().resource::<AppliedTargets>().0.len()
        };
        assert_eq!(applied(&mut app), 1);
        assert_eq!(applied(&mut app), 1);
        assert_eq!(applied(&mut app), 1);
        assert_eq!(applied(&mut app), 2);
    }

    #[test]
    fn a_backed_up_queue_is_consumed_down_to_its_bound() {
        const BOUND: usize = BufferedClientInputs::MAX_WAITING_PER_TARGET;
        let mut app = consumer_app();
        spawn_owned_endpoint(&mut app, 10);
        spawn_owned_endpoint(&mut app, 20);
        // A host that ticked slower than this producer: five ticks behind the bound.
        for seq in 1..=(BOUND as u32 + 5) {
            push_write(&mut app, 10, seq).unwrap();
        }
        push_write(&mut app, 20, 1).unwrap();
        push_write(&mut app, 20, 2).unwrap();

        app.world_mut().run_schedule(FixedFirst);
        let ack = |app: &App, gid| {
            app.world()
                .resource::<lunco_core_session::AppliedInputSeq>()
                .ack(gid)
        };
        let waiting = |app: &App, gid| app.world().resource::<BufferedClientInputs>().waiting(gid);
        assert_eq!((ack(&app, 10), waiting(&app, 10)), (5, BOUND));
        assert_eq!(
            (ack(&app, 20), waiting(&app, 20)),
            (1, 1),
            "a queue within the bound keeps one producer tick per fixed tick"
        );

        app.world_mut().run_schedule(FixedFirst);
        assert_eq!((ack(&app, 10), waiting(&app, 10)), (6, BOUND - 1));
    }

    #[test]
    fn an_uncommittable_action_ends_only_its_own_stream() {
        #[derive(Resource, Default)]
        struct Errors(Vec<String>);
        let mut app = consumer_app();
        app.init_resource::<Errors>().add_observer(
            |error: On<lunco_core::RuntimeError>, mut errors: ResMut<Errors>| {
                errors.0.push(error.event().message.clone());
            },
        );
        spawn_owned_endpoint(&mut app, 10);
        // Endpoint 5 was deleted after its producer queued two actions.
        push_write(&mut app, 5, 1).unwrap();
        push_write(&mut app, 5, 2).unwrap();
        push_write(&mut app, 10, 1).unwrap();

        app.world_mut().run_schedule(FixedFirst);
        assert_eq!(app.world().resource::<AppliedTargets>().0, [10]);
        assert_eq!(app.world().resource::<BufferedClientInputs>().waiting(5), 0);
        assert_eq!(app.world().resource::<Errors>().0.len(), 1);
        assert!(!app.world().resource::<lunco_core::RuntimeFaults>().active());
        assert!(
            !app.world()
                .resource::<lunco_physics::PhysicsHolds>()
                .is_held()
        );

        assert!(
            push_write(&mut app, 5, 2).is_err(),
            "a late action of the ended stream is refused"
        );
        spawn_owned_endpoint(&mut app, 5);
        push_write(&mut app, 5, 3).unwrap();
        push_write(&mut app, 10, 2).unwrap();
        app.world_mut().run_schedule(FixedFirst);
        assert_eq!(app.world().resource::<AppliedTargets>().0, [10, 5, 10]);
    }
}

/// Headless integration tests for the networked-pose write path. They run the
/// real `reconcile_owned_prediction` / `interpolate_proxies` systems against a
/// hand-built `World` (no GPU, no `PhysicsPlugins`) — so they execute at full
/// speed and are immune to the ~1 FPS GUI-thrash that makes on-screen
/// verification on a memory-constrained machine unreliable.
///
/// The invariant under test is the one whose violation produced the "two systems
/// fighting" turning jitter: a corrected/interpolated orientation must land on
/// avian's f64 `Rotation` (the physics truth), not only the f32
/// `Transform.rotation` — otherwise avian's writeback re-derives Transform from
/// the stale `Rotation` next tick and clobbers the correction.
#[cfg(test)]
mod pose_write_tests {
    use super::*;

    /// Run the playback clock against 20 Hz snapshots whose k-th arrival is
    /// `delay(k)` seconds after its generation time. Returns, per tick after the
    /// warm-up, the render-instant step and whether the instant was held back by
    /// the freshest sample.
    fn play(
        clock: &mut ProxyPlaybackClock,
        seconds: f64,
        warm_up: f64,
        delay: impl Fn(usize) -> Option<f64>,
    ) -> (Vec<f64>, usize) {
        let dt = 1.0 / 60.0;
        let mut steps = Vec::new();
        let mut starved = 0;
        let mut newest = f64::NEG_INFINITY;
        let mut last_t = None;
        for tick in 1..=(seconds / dt) as usize {
            let now = tick as f64 * dt;
            for k in 0..=(now / 0.05) as usize {
                let generated = k as f64 * 0.05;
                if delay(k).is_some_and(|late| generated + late <= now) {
                    newest = newest.max(generated);
                }
            }
            clock.observe_arrival(newest, now);
            let Some((t, snapped)) = advance_playback_clock(clock, newest, now, dt) else {
                continue;
            };
            if now > warm_up {
                assert!(!snapped, "a steady stream never snaps");
                if let Some(last) = last_t {
                    steps.push(t - last);
                }
                starved += usize::from(t >= newest);
            }
            last_t = Some(t);
        }
        (steps, starved)
    }

    #[test]
    fn playback_runs_at_real_time_whatever_the_arrival_jitter() {
        // Arrivals 40–160 ms after generation, in an irregular pattern.
        let late = |k: usize| Some(0.04 + 0.12 * ((k * 7919) % 13) as f64 / 12.0);
        let mut clock = ProxyPlaybackClock::default();
        let (steps, starved) = play(&mut clock, 30.0, 5.0, late);
        let dt = 1.0 / 60.0;
        for step in &steps {
            assert!(
                (step / dt - 1.0).abs() <= CLOCK_SLEW + 1e-9,
                "playback speed left real time: {}",
                step / dt
            );
        }
        assert_eq!(starved, 0, "the delay covers the measured lateness");
        // 0.12 s of lateness on top of the baseline.
        assert!((clock.delay() - (INTERP_DELAY + 0.12)).abs() < 0.03);
    }

    #[test]
    fn playback_measures_no_lateness_from_bursts_of_catch_up_ticks() {
        // Frames of 100 ms: six ticks run in a burst, then the frame's snapshots
        // are received at the true local time.
        let dt = 1.0 / 60.0;
        let mut clock = ProxyPlaybackClock::default();
        let mut stepped = 0.0;
        for frame in 1..=200 {
            let now = frame as f64 * 0.1;
            let newest = ((now - 0.02) / 0.05).floor() * 0.05;
            while stepped + dt <= now + 1e-9 {
                stepped += dt;
                advance_playback_clock(&mut clock, newest - 0.05, stepped, dt);
            }
            clock.observe_arrival(newest, now);
        }
        assert!(
            clock.delay() < INTERP_DELAY + 1e-9,
            "delay {}",
            clock.delay()
        );
    }

    #[test]
    fn playback_keeps_the_baseline_delay_on_a_steady_link() {
        let mut clock = ProxyPlaybackClock::default();
        let (_, starved) = play(&mut clock, 20.0, 2.0, |_| Some(0.02));
        assert_eq!(starved, 0);
        // Arrivals are seen at tick boundaries, so one tick of lateness at most.
        assert!(clock.delay() < INTERP_DELAY + 1.0 / 60.0 + 1e-9);
    }

    #[test]
    fn playback_resumes_on_time_after_a_quiet_stream() {
        // Nothing moves on the host between 5 s and 9 s, so nothing is sent.
        let quiet = |k: usize| (!(100..180).contains(&k)).then_some(0.03);
        let mut clock = ProxyPlaybackClock::default();
        let dt = 1.0 / 60.0;
        let mut newest = f64::NEG_INFINITY;
        for tick in 1..=(12.0 / dt) as usize {
            let now = tick as f64 * dt;
            for k in 0..=(now / 0.05) as usize {
                let generated = k as f64 * 0.05;
                if quiet(k).is_some_and(|late| generated + late <= now) {
                    newest = newest.max(generated);
                }
            }
            clock.observe_arrival(newest, now);
            let Some((t, snapped)) = advance_playback_clock(&mut clock, newest, now, dt) else {
                continue;
            };
            if now > 1.0 {
                assert!(!snapped);
            }
            if now > 9.3 {
                // Host time is `now - 0.03`; the render instant is the delay behind.
                let behind = now - 0.03 - t;
                assert!(
                    (behind - clock.delay()).abs() < 0.03,
                    "render instant is {behind} s behind the host at {now} s"
                );
            }
        }
    }

    #[test]
    fn a_held_control_counts_only_while_the_body_is_under_way() {
        // Predicted: its own motion decides.
        assert!(under_way(true, (1.0, 0.0), None));
        assert!(under_way(true, (0.0, 0.5), None));
        assert!(!under_way(true, (0.05, 0.05), Some((2.0, 0.0))));
        // A proxy: the host's motion decides, and only above the resume speeds,
        // so the correction that eases a parked proxy onto its pose is not motion.
        assert!(!under_way(false, (0.4, 0.0), Some((0.0, 0.0))));
        assert!(!under_way(false, (0.0, 0.0), Some((0.2, 0.0))));
        assert!(under_way(false, (0.0, 0.0), Some((0.5, 0.0))));
        assert!(!under_way(false, (1.0, 1.0), None));
    }

    #[test]
    fn playback_holds_a_seated_instant_until_the_clock_reaches_it() {
        let mut clock = ProxyPlaybackClock::default();
        let dt = 1.0 / 60.0;
        let mut newest = f64::NEG_INFINITY;
        let mut now = 0.0;
        // Two seconds of a steady stream, then the host stops at `newest`.
        for tick in 1..=120 {
            now = f64::from(tick) * dt;
            newest = (now / 0.05).floor() * 0.05;
            clock.observe_arrival(newest, now);
            advance_playback_clock(&mut clock, newest, now, dt);
        }
        let behind = newest - clock.t;
        assert!(
            behind > 0.1,
            "playback runs {behind} s behind the newest sample"
        );
        // The stopped client seats its proxies on the newest sample.
        clock.t = newest;
        // The simulation resumes: local time continues where it stopped.
        let mut held = 0;
        let mut last = clock.t;
        for tick in 121..=180 {
            now = f64::from(tick) * dt;
            newest = (now / 0.05).floor() * 0.05;
            clock.observe_arrival(newest, now);
            let (t, snapped) = advance_playback_clock(&mut clock, newest, now, dt).unwrap();
            assert!(!snapped);
            assert!(t >= last, "the render instant went back from {last} to {t}");
            held += usize::from(t == last);
            last = t;
        }
        // It waits about the playback delay, then follows the stream again.
        assert!((6..=16).contains(&held), "held for {held} ticks");
        assert!((now - last - clock.delay()).abs() < 0.03);
    }

    use bevy::ecs::system::RunSystemOnce;

    fn registry_with(world: &mut World, e: Entity, gid: u64) {
        let mut reg = lunco_api::registry::ApiEntityRegistry::default();
        reg.assign(e, lunco_core::GlobalEntityId::from_raw(gid));
        world.insert_resource(reg);
    }

    /// Reconcile (owned rover): a Correct-class divergence must NOT pop the pose —
    /// it parks a [`PendingCorrection`] residual, and `drain_pending_corrections`
    /// then moves avian `Rotation` (the physics truth — interpolation re-derives
    /// `Transform` from it) toward authority in small per-tick steps. Direct
    /// `Transform` writes are forbidden: `bevy_transform_interpolation`
    /// (`interpolate_all()`) treats them as teleports and resets its easing,
    /// which was the hold-the-key client jitter.
    #[test]
    fn reconcile_correction_writes_avian_rotation() {
        let mut world = World::new();
        world.init_resource::<lunco_core_runtime::SimulationTimeline>();
        world.init_resource::<Messages<lunco_core_session::BodyPoseCorrected>>();
        world.init_resource::<InterpBuffers>();
        world.init_resource::<crate::wheel_spin::WheelSpinBuffers>();
        world.init_resource::<InputLead>();
        world.init_resource::<PredictionStepClock>();
        world.init_resource::<PredictedStateLog>();
        world.init_resource::<lunco_core_session::OwnedInputLog>();
        world.init_resource::<crate::session::DivergenceStats>();

        let gid = 0x00AB_CDEFu64;
        let predicted = Quat::IDENTITY; // == Transform::default().rotation
        let authoritative = Quat::from_rotation_y(0.5); // 0.5 rad ≫ eps_rot (0.03)

        let e = world
            .spawn((
                Transform::default(),
                Position::default(),
                Rotation::default(),
                LinearVelocity::default(),
                AngularVelocity::default(),
                lunco_core::GlobalEntityId::from_raw(gid),
                lunco_core_session::OwnedLocally,
                lunco_core_session::NetReplicate,
            ))
            .id();
        registry_with(&mut world, e, gid);

        // This client really did emit input seq 1 — the stale-ack guard (review N1)
        // only accepts an ack it could have produced.
        world
            .resource_mut::<lunco_core_session::OwnedInputLog>()
            .0
            .entry(gid)
            .or_default()
            .next_seq = 1;
        // …and its fifth local step was the first to integrate that input.
        world
            .resource_mut::<lunco_core_session::OwnedInputLog>()
            .0
            .entry(gid)
            .or_default()
            .integrated
            .push_back((1, 5));
        // We predicted `predicted` at input seq 1…
        world
            .resource_mut::<PredictedStateLog>()
            .0
            .entry(gid)
            .or_default()
            .ring
            .push_back(PredictedState {
                step: 5,
                pos: Vec3::ZERO,
                rot: predicted,
                lv: DVec3::ZERO,
                av: DVec3::ZERO,
            });
        // …and the host acks seq 1 with a divergent authoritative orientation.
        world
            .resource_mut::<InterpBuffers>()
            .0
            .entry(gid)
            .or_default()
            .push_back(InterpSample {
                gen_t: 0.0,
                pos: Vec3::ZERO,
                rot: authoritative,
                pos_world: GridPos(DVec3::ZERO),
                lv: DVec3::ZERO,
                av: DVec3::ZERO,
                last_input_seq: 1,
                input_steps: 1,
            });

        world.run_system_once(reconcile_owned_prediction).unwrap();

        // The reconciler must NOT have popped the pose (no direct writes)…
        let tf_rot = world.entity(e).get::<Transform>().unwrap().rotation;
        assert!(
            tf_rot.angle_between(predicted) < 1e-6,
            "Correct-class divergence must not pop Transform; got {tf_rot:?}"
        );
        // …instead it parked a rotation residual…
        let pc = world
            .entity(e)
            .get::<PendingCorrection>()
            .copied()
            .expect("reconcile should park a PendingCorrection");
        assert!(
            pc.rot.angle_between(Quat::IDENTITY) > 1e-3,
            "pending correction should carry the rotation error; got {pc:?}"
        );
        // …which the drain converges onto avian `Rotation` (physics truth) in
        // small per-tick steps, never exceeding the per-tick cap.
        let before = world.entity(e).get::<Rotation>().unwrap().0;
        world.run_system_once(drain_pending_corrections).unwrap();
        let after = world.entity(e).get::<Rotation>().unwrap().0;
        let step = after.angle_between(before);
        assert!(
            step > 1e-4,
            "drain should rotate avian Rotation toward authority; step={step}"
        );
        assert!(
            step <= CORRECTION_MAX_ROT_PER_TICK as f32 + 1e-4,
            "per-tick rotation nudge must respect the cap; step={step}"
        );
        // Draining repeatedly converges (residual shrinks monotonically).
        for _ in 0..600 {
            world.run_system_once(drain_pending_corrections).unwrap();
        }
        let settled = world.entity(e).get::<Rotation>().unwrap().0;
        let target = predicted.slerp(authoritative, 0.3); // blend=0.3 nudge target
        assert!(
            settled.angle_between(target) < 0.01,
            "drained Rotation should reach the blended correction target; \
             got {settled:?} vs {target:?}"
        );
    }

    /// A correction moves the vehicle as one: a link this peer simulates takes
    /// the body's step and turns about the body. A link of another vehicle stays.
    #[test]
    fn a_correction_moves_the_links_with_their_body() {
        let mut world = World::new();
        world.init_resource::<lunco_core_runtime::SimulationTimeline>();
        world.init_resource::<Messages<lunco_core_session::BodyPoseCorrected>>();
        let link = |world: &mut World, at: DVec3| {
            world
                .spawn((
                    Position(at),
                    Rotation::default(),
                    lunco_core_session::ArticulatedLink,
                    lunco_core_session::OwnedLocally,
                ))
                .id()
        };
        let body = world
            .spawn((
                Position(DVec3::new(10.0, 0.0, 0.0)),
                Rotation::default(),
                PendingCorrection {
                    pos: Vec3::new(0.004, 0.0, 0.0),
                    rot: Quat::from_rotation_y(0.01),
                },
            ))
            .id();
        let wheel = link(&mut world, DVec3::new(11.0, 0.0, 0.0));
        world.entity_mut(wheel).insert(ChildOf(body));
        let other = link(&mut world, DVec3::new(20.0, 0.0, 0.0));

        world.run_system_once(drain_pending_corrections).unwrap();

        let announced: Vec<_> = world
            .resource_mut::<Messages<lunco_core_session::BodyPoseCorrected>>()
            .drain()
            .collect();
        assert_eq!(announced, [lunco_core_session::BodyPoseCorrected { body }]);

        let position =
            |world: &World, entity: Entity| world.entity(entity).get::<Position>().unwrap().0;
        let step = position(&world, body) - DVec3::new(10.0, 0.0, 0.0);
        let turn = world.entity(body).get::<Rotation>().unwrap().0;
        assert!(step.x > 0.0 && turn.angle_between(Quat::IDENTITY) > 0.0);
        let expected = position(&world, body) + turn.as_dquat() * DVec3::X;
        assert!(
            (position(&world, wheel) - expected).length() < 1e-9,
            "the wheel keeps its place on the body; got {:?}",
            position(&world, wheel)
        );
        assert_eq!(world.entity(wheel).get::<Rotation>().unwrap().0, turn);
        assert_eq!(position(&world, other), DVec3::new(20.0, 0.0, 0.0));
    }

    /// A vehicle taken over starts in the host's configuration: a body with a
    /// snapshot takes it, a wheel without one moves with the link that carries
    /// it, and another vehicle stays. The states predicted before are dropped.
    #[test]
    fn a_takeover_seats_the_links_on_the_hosts_state() {
        let mut world = World::new();
        world.init_resource::<InterpBuffers>();
        world.init_resource::<crate::wheel_spin::WheelSpinBuffers>();
        world.init_resource::<InputLead>();
        world.init_resource::<PredictionStepClock>();
        world.init_resource::<lunco_core_runtime::SimulationTimeline>();
        world.init_resource::<PredictedStateLog>();
        world
            .resource_mut::<PredictedStateLog>()
            .0
            .entry(1)
            .or_default()
            .ring
            .push_back(PredictedState {
                step: 580,
                pos: Vec3::ZERO,
                rot: Quat::IDENTITY,
                lv: DVec3::ZERO,
                av: DVec3::ZERO,
            });
        let body = |world: &mut World, gid: Option<u64>, at: DVec3| {
            let mut entity = world.spawn((
                Position(at),
                Rotation::default(),
                LinearVelocity::default(),
                AngularVelocity::default(),
                ComputedCenterOfMass::default(),
            ));
            if let Some(gid) = gid {
                entity.insert(lunco_core::GlobalEntityId::from_raw(gid));
            }
            entity.id()
        };
        let chassis = body(&mut world, Some(1), DVec3::new(0.0, 1.0, 0.0));
        let slider = body(&mut world, Some(2), DVec3::new(1.0, 0.5, 0.0));
        let wheel = body(&mut world, Some(3), DVec3::new(1.0, 0.3, 0.0));
        let other = body(&mut world, None, DVec3::new(9.0, 0.3, 0.0));
        world
            .entity_mut(chassis)
            .insert(lunco_core_session::ArticulatedVehicle);
        world
            .entity_mut(slider)
            .insert((lunco_core_session::ArticulatedLink, ChildOf(chassis)));
        world
            .entity_mut(wheel)
            .insert((lunco_core_session::ArticulatedLink, ChildOf(slider)));
        world
            .entity_mut(other)
            .insert(lunco_core_session::ArticulatedLink);
        let mut sample = |gid: u64, at: DVec3, lv: DVec3| {
            world
                .resource_mut::<InterpBuffers>()
                .0
                .entry(gid)
                .or_default()
                .push_back(InterpSample {
                    gen_t: 1.0,
                    pos: at.as_vec3(),
                    rot: Quat::IDENTITY,
                    pos_world: GridPos(at),
                    lv,
                    av: DVec3::ZERO,
                    last_input_seq: 0,
                    input_steps: 0,
                });
        };
        // The host has the chassis 2 m on and the slider pressed in by 0.03 m.
        sample(1, DVec3::new(2.0, 1.0, 0.0), DVec3::X);
        sample(2, DVec3::new(3.0, 0.53, 0.0), DVec3::X);
        world
            .entity_mut(slider)
            .insert(AngularVelocity(Vec3::Z * 0.5));
        world.entity_mut(wheel).insert((
            AngularVelocity(Vec3::Z * 5.5),
            lunco_core_session::WheelAxle {
                carrier: slider,
                axle: DVec3::Z,
            },
        ));
        world
            .resource_mut::<crate::wheel_spin::WheelSpinBuffers>()
            .report(3, 1.0, 7.0);

        // No input has been acknowledged yet: the bodies take their snapshots
        // as sent, however long ago that was.
        seat_on_newest_snapshot(&mut world, chassis, lunco_core_runtime::SimTick(600));
        assert!(world.resource::<PredictedStateLog>().0[&1].ring.is_empty());

        let position =
            |world: &World, entity: Entity| world.entity(entity).get::<Position>().unwrap().0;
        assert_eq!(position(&world, chassis), DVec3::new(2.0, 1.0, 0.0));
        assert_eq!(position(&world, slider), DVec3::new(3.0, 0.53, 0.0));
        assert!((position(&world, wheel) - DVec3::new(3.0, 0.33, 0.0)).length() < 1e-9);
        assert_eq!(
            world.entity(wheel).get::<LinearVelocity>().unwrap().0,
            Vec3::X
        );
        // The wheel was shown at 5 rad/s on a slider that turned at 0.5 rad/s.
        // The host has the slider not turning and the wheel slipping at 7.
        assert_eq!(
            world.entity(wheel).get::<AngularVelocity>().unwrap().0,
            Vec3::Z * 7.0
        );
        assert_eq!(position(&world, other), DVec3::new(9.0, 0.3, 0.0));
    }

    /// A vehicle taken over while it moves starts where the host will have it
    /// when it takes the input: the snapshot advanced by its age and the
    /// measured input lead, the body turning about its centre of mass and
    /// keeping its acceleration along its travel. The advance is limited, and
    /// a body at rest stays on its snapshot.
    #[test]
    fn a_takeover_of_a_moving_vehicle_starts_where_the_host_takes_the_input() {
        let timeline = lunco_core_runtime::SimulationTimeline::default();
        let tick = lunco_core_runtime::SimTick(60);
        let now = timeline.seconds_at(tick);
        let seat_after =
            |earlier: Option<(f64, DVec3)>, sample_age: f64, lead: f64, lv: DVec3, av: DVec3| {
                let mut world = World::new();
                world.init_resource::<InterpBuffers>();
                world.init_resource::<crate::wheel_spin::WheelSpinBuffers>();
                world.init_resource::<lunco_core_runtime::SimulationTimeline>();
                let mut measured = InputLead::default();
                measured.observe(lead);
                world.insert_resource(measured);
                world.init_resource::<PredictedStateLog>();
                let chassis = world
                    .spawn((
                        Position(DVec3::ZERO),
                        Rotation::default(),
                        LinearVelocity::default(),
                        AngularVelocity::default(),
                        ComputedCenterOfMass(Vec3::X),
                        lunco_core::GlobalEntityId::from_raw(1),
                        lunco_core_session::ArticulatedVehicle,
                    ))
                    .id();
                let sample = |gen_t: f64, lv: DVec3| InterpSample {
                    gen_t,
                    pos: Vec3::ZERO,
                    rot: Quat::IDENTITY,
                    pos_world: GridPos(DVec3::new(2.0, 1.0, 0.0)),
                    lv,
                    av,
                    last_input_seq: 0,
                    input_steps: 0,
                };
                let mut buffers = world.resource_mut::<InterpBuffers>();
                let buffer = buffers.0.entry(1).or_default();
                if let Some((before, earlier_lv)) = earlier {
                    buffer.push_back(sample(now - sample_age - before, earlier_lv));
                }
                buffer.push_back(sample(now - sample_age, lv));
                seat_on_newest_snapshot(&mut world, chassis, tick);
                let chassis = world.entity(chassis);
                (
                    chassis.get::<Position>().unwrap().0,
                    chassis.get::<Rotation>().unwrap().0,
                    chassis.get::<LinearVelocity>().unwrap().0,
                )
            };
        let seat = |sample_age: f64, lead: f64, lv: DVec3, av: DVec3| {
            seat_after(None, sample_age, lead, lv, av)
        };

        // 0.05 s old and 0.05 s of lead at 3 m/s: 0.3 m on, velocity kept.
        let (position, rotation, velocity) = seat(0.05, 0.05, DVec3::X * 3.0, DVec3::ZERO);
        assert!(
            (position - DVec3::new(2.3, 1.0, 0.0)).length() < 1e-9,
            "{position}"
        );
        assert_eq!(rotation, Quat::IDENTITY);
        assert_eq!(velocity, Vec3::X * 3.0);

        // Turning at 1 rad/s about a centre of mass 1 m ahead of the origin:
        // the centre stays, the origin swings around it.
        let (position, rotation, _) = seat(0.05, 0.05, DVec3::ZERO, DVec3::Y);
        let turn = Quat::from_rotation_y(0.1);
        assert!(rotation.angle_between(turn) < 1e-6);
        let expected = DVec3::new(3.0, 1.0, 0.0) - (turn * Vec3::X).as_dvec3();
        assert!((position - expected).length() < 1e-6, "{position}");

        // A snapshot that old is advanced by the limit only.
        let (position, _, _) = seat(2.0, 0.05, DVec3::X * 3.0, DVec3::ZERO);
        let limit = 2.0 + 3.0 * INTERP_MAX_EXTRAPOLATION;
        assert!((position.x - limit).abs() < 1e-9, "{position}");

        // A client whose clock runs ahead of the host's does not move it back.
        let (position, _, _) = seat(0.0, -0.05, DVec3::X * 3.0, DVec3::ZERO);
        assert_eq!(position, DVec3::new(2.0, 1.0, 0.0));

        // At rest it stays on its snapshot.
        let (position, _, _) = seat(0.05, 0.05, DVec3::ZERO, DVec3::ZERO);
        assert_eq!(position, DVec3::new(2.0, 1.0, 0.0));

        // It gained 0.1 m/s along its travel in the 0.05 s before the snapshot,
        // and bounced upwards: 2 m/s² along the travel for the 0.1 s.
        let (position, _, velocity) = seat_after(
            Some((0.05, DVec3::new(2.9, 0.4, 0.0))),
            0.05,
            0.05,
            DVec3::X * 3.0,
            DVec3::ZERO,
        );
        assert!(
            (position - DVec3::new(2.31, 1.0, 0.0)).length() < 1e-9,
            "{position}"
        );
        assert!((velocity - Vec3::X * 3.2).length() < 1e-6, "{velocity}");

        // A snapshot from long before says nothing about the acceleration now,
        // and a change that fast is an impact.
        for earlier in [(0.5, DVec3::X * 2.0), (0.05, DVec3::X * 2.0)] {
            let (position, _, velocity) =
                seat_after(Some(earlier), 0.05, 0.05, DVec3::X * 3.0, DVec3::ZERO);
            assert!((position.x - 2.3).abs() < 1e-9, "{position}");
            assert_eq!(velocity, Vec3::X * 3.0);
        }
    }

    /// The first acknowledgement of an input frame measures how far ahead the
    /// host is when it takes this client's input; the newest of the
    /// measurements is the estimate.
    #[test]
    fn an_acknowledged_frame_measures_the_input_lead() {
        let gid = 0x00DD_0002u64;
        let (mut world, _) = held_input_world(gid, 2.0);
        let timeline = lunco_core_runtime::SimulationTimeline::default();
        // Seq 1 was committed in the step of tick 30. The host's snapshot of
        // tick 46 has integrated it for ten steps: its first step with the
        // frame started from the state of tick 36, six ticks ahead.
        world
            .resource_mut::<lunco_core_session::OwnedInputLog>()
            .0
            .get_mut(&gid)
            .unwrap()
            .frames
            .push_back(lunco_core_session::InputFrame {
                seq: 1,
                tick: 30,
                producer: lunco_command_contracts::SessionId(7),
                action: lunco_core_session::PortControlAction::Writes(Vec::new()),
                control_levels: Vec::new(),
                input_values: Vec::new(),
            });
        assert_eq!(world.resource::<InputLead>().secs(), None);
        held_input_snapshot(
            &mut world,
            gid,
            timeline.seconds_at(lunco_core_runtime::SimTick(46)),
            10,
            1.4,
        );
        world.run_system_once(reconcile_owned_prediction).unwrap();
        let measured = world.resource::<InputLead>().secs().unwrap();
        assert!(
            (measured - 6.0 * timeline.secs_per_tick()).abs() < 1e-9,
            "{measured}"
        );

        // A later snapshot of the same frame is no new measurement.
        held_input_snapshot(
            &mut world,
            gid,
            timeline.seconds_at(lunco_core_runtime::SimTick(49)),
            12,
            1.6,
        );
        world.run_system_once(reconcile_owned_prediction).unwrap();
        assert_eq!(world.resource::<InputLead>().secs(), Some(measured));
    }

    /// A joint is out of the solver while neither of its bodies is simulated
    /// here, and back in it once one is. A joint another owner disabled stays
    /// that owner's.
    #[test]
    fn a_joint_is_solved_only_while_one_of_its_bodies_is_simulated() {
        use bevy::ecs::system::RunSystemOnce;
        let mut world = World::new();
        world.add_observer(solve_joints_of_simulated_body);
        let body = |world: &mut World, mode: RigidBody| world.spawn(mode).id();
        let joint = |world: &mut World, body0: Entity, body1: Entity| {
            world
                .spawn(lunco_physics::PhysicsJointLink { body0, body1 })
                .id()
        };
        let state = |world: &World, joint: Entity| {
            let joint = world.entity(joint);
            (
                joint.contains::<JointDisabled>(),
                joint.contains::<FollowedJoint>(),
            )
        };
        let chassis = body(&mut world, RigidBody::Kinematic);
        let slider = body(&mut world, RigidBody::Kinematic);
        let ground = body(&mut world, RigidBody::Static);
        let crate_body = body(&mut world, RigidBody::Dynamic);
        let suspension = joint(&mut world, chassis, slider);
        let dock = joint(&mut world, chassis, ground);
        let tow = joint(&mut world, chassis, crate_body);
        let paused = joint(&mut world, chassis, slider);
        world
            .entity_mut(paused)
            .insert((JointDisabled, lunco_physics::PhysicsObjectPaused));

        world.run_system_once(hold_followed_joints).unwrap();
        assert_eq!(state(&world, suspension), (true, true));
        assert_eq!(state(&world, dock), (true, true));
        assert_eq!(state(&world, tow), (false, false));
        assert_eq!(state(&world, paused), (true, false));

        // An object pause lands on a joint this client already holds.
        world
            .entity_mut(dock)
            .insert(lunco_physics::PhysicsObjectPaused);
        world.entity_mut(chassis).insert(RigidBody::Dynamic);
        world.flush();
        assert_eq!(state(&world, suspension), (false, false));
        assert_eq!(state(&world, dock), (true, false));
        assert_eq!(state(&world, paused), (true, false));

        world.entity_mut(chassis).insert(RigidBody::Kinematic);
        world.run_system_once(hold_followed_joints).unwrap();
        assert_eq!(state(&world, suspension), (true, true));
    }

    /// The step that commits an active input for an owned vehicle hands the
    /// vehicle and its links to the local solver. An input that is not active,
    /// and another vehicle's link, leave the bodies followers.
    #[test]
    fn a_committed_active_input_starts_simulating_the_vehicle() {
        const DRIVER: lunco_command_contracts::SessionId = lunco_command_contracts::SessionId(7);
        let mut world = World::new();
        world.insert_resource(lunco_core_session::NetworkRole::Client);
        world.insert_resource(lunco_core_session::LocalSession(DRIVER));
        world.insert_resource(lunco_core_runtime::SimTick(40));
        world.init_resource::<lunco_core_session::SessionRegistry>();
        world.init_resource::<lunco_core_session::OwnedInputLog>();
        world.insert_resource(VisualLeadSettings {
            enabled: false,
            ..Default::default()
        });
        world.init_resource::<InterpBuffers>();
        world.init_resource::<crate::wheel_spin::WheelSpinBuffers>();
        world.init_resource::<InputLead>();
        world.init_resource::<PredictionStepClock>();
        world.init_resource::<PredictedStateLog>();
        world.init_resource::<lunco_core_runtime::SimulationTimeline>();
        world.add_observer(simulate_on_committed_control);
        let body = |world: &mut World| {
            world
                .spawn((
                    RigidBody::Kinematic,
                    Position::default(),
                    Rotation::default(),
                    LinearVelocity::default(),
                    AngularVelocity::default(),
                ))
                .id()
        };
        let vehicle = |world: &mut World, gid: u64| {
            let root = body(world);
            world.entity_mut(root).insert((
                lunco_core::GlobalEntityId::from_raw(gid),
                lunco_core_session::NetReplicate,
                lunco_core_session::ArticulatedVehicle,
            ));
            let wheel = body(world);
            world
                .entity_mut(wheel)
                .insert((lunco_core_session::ArticulatedLink, ChildOf(root)));
            world
                .resource_mut::<lunco_core_session::SessionRegistry>()
                .claim(DRIVER, gid)
                .unwrap();
            (root, wheel)
        };
        let (driven, driven_wheel) = vehicle(&mut world, 1);
        let (idle, idle_wheel) = vehicle(&mut world, 2);
        world
            .resource_mut::<lunco_core_session::OwnedInputLog>()
            .0
            .entry(1)
            .or_default()
            .last_active_tick = 40;
        let commit = |world: &mut World, target: Entity| {
            world.trigger(lunco_core_session::PortControlCommitted {
                target,
                frame: lunco_core_session::InputFrame {
                    seq: 1,
                    tick: 40,
                    producer: DRIVER,
                    action: lunco_core_session::PortControlAction::Writes(Vec::new()),
                    control_levels: Vec::new(),
                    input_values: Vec::new(),
                },
            });
            world.flush();
        };
        commit(&mut world, driven);
        commit(&mut world, idle);

        let simulated = |world: &World, entity: Entity| {
            world
                .entity(entity)
                .contains::<lunco_core_session::OwnedLocally>()
                && *world.entity(entity).get::<RigidBody>().unwrap() == RigidBody::Dynamic
        };
        assert!(simulated(&world, driven) && simulated(&world, driven_wheel));
        assert!(!simulated(&world, idle) && !simulated(&world, idle_wheel));
    }

    /// Proxy interpolation must likewise write avian `Rotation`.
    #[test]
    fn interpolate_proxy_writes_avian_rotation() {
        let mut world = World::new();
        world.init_resource::<InterpBuffers>();
        world.init_resource::<crate::wheel_spin::WheelSpinBuffers>();
        // Clock is now an external resource (advanced in FixedUpdate by
        // `drive_kinematic_proxies`); seat it at the render instant directly. For
        // the single sample at gen_t 0, render_t = −INTERP_DELAY ⇒ snap-to-oldest.
        world.insert_resource(ProxyPlaybackClock {
            t: -INTERP_DELAY,
            init: true,
            ..Default::default()
        });

        let gid = 0x00AB_0002u64;
        let target = Quat::from_rotation_y(0.8);

        let e = world
            .spawn((
                Transform::default(),
                Position::default(),
                Rotation::default(),
                lunco_core::GlobalEntityId::from_raw(gid),
                lunco_core_session::NetReplicate, // NOT OwnedLocally → treated as a proxy
            ))
            .id();
        registry_with(&mut world, e, gid);

        world
            .resource_mut::<InterpBuffers>()
            .0
            .entry(gid)
            .or_default()
            .push_back(InterpSample {
                gen_t: 0.0,
                pos: Vec3::ZERO,
                rot: target,
                pos_world: GridPos(DVec3::ZERO),
                lv: DVec3::ZERO,
                av: DVec3::ZERO,
                last_input_seq: 0,
                input_steps: 1,
            });

        world.run_system_once(interpolate_proxies).unwrap();

        let tf_rot = world.entity(e).get::<Transform>().unwrap().rotation;
        let avian_rot = world.entity(e).get::<Rotation>().unwrap().0;
        assert!(
            tf_rot.angle_between(target) < 1e-4,
            "proxy Transform should take the sample rotation; got {tf_rot:?}"
        );
        assert!(
            tf_rot.angle_between(avian_rot) < 1e-4,
            "proxy avian Rotation {avian_rot:?} must match Transform.rotation {tf_rot:?}"
        );
    }

    /// The bursty-delivery fix: a batch of snapshots that all arrive in the SAME
    /// frame (sender render-throttled while unfocused) must still interpolate
    /// smoothly, because each carries its host `SimTick` and is keyed in tick-space
    /// — not the local receipt time (which would be identical for the whole burst
    /// and collapse it to one effective sample → the visible proxy "jump").
    ///
    /// We push 7 samples in one `ingest_snapshots` call (one frame), positioned
    /// linearly along the host-tick timebase, then run `interpolate_proxies` once
    /// and assert the rendered pose is a true mid-bracket lerp, not a snap to an
    /// endpoint.
    #[test]
    fn bursty_snapshots_interpolate_in_tick_space() {
        use crate::session::{IncomingSnapshots, SnapshotSample};

        let mut world = World::new();
        world.init_resource::<lunco_core_runtime::SimulationTimeline>();
        world.init_resource::<InterpBuffers>();
        world.init_resource::<crate::wheel_spin::WheelSpinBuffers>();
        world.init_resource::<IncomingSnapshots>();
        world.init_resource::<Time<Fixed>>();
        // newest_gen 0.50 − INTERP_DELAY 0.18 = 0.32 render instant (the clock is
        // external now; seat it where the old self-advancing clock would have eased
        // to on first sight).
        world.insert_resource(ProxyPlaybackClock {
            t: 0.32,
            init: true,
            ..Default::default()
        });

        let gid = 0x00AB_0003u64;
        let e = world
            .spawn((
                Transform::default(),
                Position::default(),
                Rotation::default(),
                lunco_core::GlobalEntityId::from_raw(gid),
                lunco_core_session::NetReplicate,
            ))
            .id();
        registry_with(&mut world, e, gid);

        // 7 snapshots at 20 Hz (3 host ticks apart at 60 Hz), spanning gen_t
        // 0.20‥0.50 s, with absolute X moving linearly at 100 m per second of
        // tick-time (so X == gen_t × 100). ALL queued before a single ingest →
        // they arrive as one burst at identical local receipt time.
        let identity_r = [0.0, 0.0, 0.0, 1.0];
        for k in 0..7u64 {
            let tick = 12 + k * 3; // 12,15,…,30  ⇒ gen_t 0.20,0.25,…,0.50
            let gen_t = lunco_core_runtime::SimulationTimeline::default()
                .seconds_at(lunco_core_runtime::SimTick(tick));
            let x = (gen_t * 100.0) as f32;
            world
                .resource_mut::<IncomingSnapshots>()
                .0
                .push(SnapshotSample {
                    gid,
                    tick,
                    t: [x, 0.0, 0.0],
                    r: identity_r,
                    lv: [100.0, 0.0, 0.0], // unused here (we bracket, never extrapolate)
                    av: [0.0; 3],
                    last_input_seq: 0,
                    input_steps: 1,
                    pos: [gen_t * 100.0, 0.0, 0.0],
                });
        }

        // One frame: the whole burst lands in the buffer at once.
        world.run_system_once(ingest_snapshots).unwrap();
        assert_eq!(
            world
                .resource::<InterpBuffers>()
                .0
                .get(&gid)
                .map(|b| b.len()),
            Some(7),
            "all 7 burst samples must be distinct buffer entries"
        );

        world.run_system_once(interpolate_proxies).unwrap();

        // newest_gen = 0.50; render_t = 0.50 − INTERP_DELAY(0.18) = 0.32, which
        // brackets the samples at gen_t 0.30 (x=30) and 0.35 (x=35):
        //   alpha = (0.32 − 0.30)/0.05 = 0.4  ⇒  x = 30 + 0.4·5 = 32.
        // A receipt-time-keyed buffer would have collapsed the burst and snapped to
        // an endpoint (x=20 or x=50) instead.
        let x = world.entity(e).get::<Transform>().unwrap().translation.x;
        assert!(
            (x - 32.0).abs() < 0.1,
            "expected mid-bracket lerp x≈32 (proof of tick-space interpolation), got {x}"
        );
    }

    /// A snapshot's rotation crosses the wire as a raw quaternion. One that is
    /// not a unit quaternion is not buffered and holds physics.
    #[test]
    fn a_snapshot_with_a_rotation_that_is_not_unit_holds_physics() {
        use crate::session::{IncomingSnapshots, SnapshotSample};

        let mut world = World::new();
        world.init_resource::<lunco_core_runtime::SimulationTimeline>();
        world.init_resource::<InterpBuffers>();
        world.init_resource::<crate::wheel_spin::WheelSpinBuffers>();
        world.init_resource::<IncomingSnapshots>();
        world.init_resource::<Time<Fixed>>();
        world.init_resource::<ProxyPlaybackClock>();
        world.init_resource::<lunco_physics::PhysicsHolds>();
        let sample = |r: [f32; 4]| SnapshotSample {
            gid: 7,
            tick: 12,
            t: [1.0, 0.0, 0.0],
            r,
            lv: [0.0; 3],
            av: [0.0; 3],
            last_input_seq: 0,
            input_steps: 0,
            pos: [1.0, 0.0, 0.0],
        };
        for rotation in [[0.0; 4], [0.0, 0.0, 0.0, 2.0], [f32::NAN, 0.0, 0.0, 1.0]] {
            world
                .resource_mut::<lunco_physics::PhysicsHolds>()
                .set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, false);
            world
                .resource_mut::<IncomingSnapshots>()
                .0
                .push(sample(rotation));
            world.run_system_once(ingest_snapshots).unwrap();
            assert!(
                world
                    .resource::<lunco_physics::PhysicsHolds>()
                    .holds(lunco_physics::PhysicsHolds::SAFETY_FAILURE),
                "{rotation:?}"
            );
            assert!(
                world
                    .resource::<InterpBuffers>()
                    .0
                    .get(&7)
                    .is_none_or(VecDeque::is_empty)
            );
            world.resource_mut::<IncomingSnapshots>().0.clear();
        }
        world
            .resource_mut::<lunco_physics::PhysicsHolds>()
            .set(lunco_physics::PhysicsHolds::SAFETY_FAILURE, false);
        world
            .resource_mut::<IncomingSnapshots>()
            .0
            .push(sample(Quat::from_rotation_x(0.3).to_array()));
        world.run_system_once(ingest_snapshots).unwrap();
        assert!(
            !world
                .resource::<lunco_physics::PhysicsHolds>()
                .holds(lunco_physics::PhysicsHolds::SAFETY_FAILURE)
        );
        assert_eq!(world.resource::<InterpBuffers>().0[&7].len(), 1);
    }

    /// A client world with one body simulated beside the driven one. Its
    /// predicted history says it rested at the origin up to local step 12 and
    /// then moved 0.01 m per step along x; the present is local step 20. The
    /// host's state of 0.10 s is shown by local step 14.
    fn pushed_prop_world(gid: u64) -> (World, Entity) {
        let mut world = World::new();
        world.init_resource::<InterpBuffers>();
        world.init_resource::<crate::wheel_spin::WheelSpinBuffers>();
        world.init_resource::<FreePredictedStateLog>();
        world.init_resource::<crate::session::DivergenceStats>();
        world.init_resource::<lunco_core_runtime::SimulationTimeline>();
        world.insert_resource(PredictionStepClock {
            anchor: Some((0.10, 14)),
        });
        world.insert_resource(lunco_core_session::NetworkRole::Client);
        world.insert_resource(lunco_core_session::NetStatus {
            connected: true,
            ..Default::default()
        });
        let pushed = DVec3::new(0.6, 0.0, 0.0);
        let e = world
            .spawn((
                Position(DVec3::new(0.08, 0.0, 0.0)),
                Rotation::default(),
                LinearVelocity(pushed.as_vec3()),
                AngularVelocity::default(),
                lunco_core::GlobalEntityId::from_raw(gid),
                lunco_core_session::PredictedDynamic,
            ))
            .id();
        let mut log = world.resource_mut::<FreePredictedStateLog>();
        let ring = &mut log.0.entry(gid).or_default().ring;
        for step in 10..=20u64 {
            let moving = step > 12;
            ring.push_back(FreePredictedState {
                step,
                pos: DVec3::new(0.01 * step.saturating_sub(12) as f64, 0.0, 0.0),
                rot: Quat::IDENTITY,
                lv: if moving { pushed } else { DVec3::ZERO },
                av: DVec3::ZERO,
            });
        }
        (world, e)
    }

    /// A snapshot of `gid` generated `steps_after` host steps after 0.10 s.
    fn prop_snapshot(world: &mut World, gid: u64, steps_after: i32, x: f64, lv: DVec3) {
        let secs_per_tick = world
            .resource::<lunco_core_runtime::SimulationTimeline>()
            .secs_per_tick();
        world
            .resource_mut::<InterpBuffers>()
            .0
            .entry(gid)
            .or_default()
            .push_back(InterpSample {
                gen_t: 0.10 + f64::from(steps_after) * secs_per_tick,
                pos: Vec3::new(x as f32, 0.0, 0.0),
                rot: Quat::IDENTITY,
                pos_world: GridPos(DVec3::new(x, 0.0, 0.0)),
                lv,
                av: DVec3::ZERO,
                last_input_seq: 0,
                input_steps: 0,
            });
    }

    /// A body this client simulates beside its own runs ahead of the host like
    /// the vehicle that pushes it, so each snapshot is compared with the state
    /// predicted for the snapshot's instant. The host still has the body at
    /// rest when the client already pushes it; that is no error.
    #[test]
    fn a_pushed_prop_is_compared_with_the_host_at_the_same_instant() {
        let gid = 0x00BB_0001u64;
        let (mut world, e) = pushed_prop_world(gid);
        let untouched = |world: &World| {
            let body = world.entity(e);
            body.get::<PendingCorrection>().is_none()
                && body.get::<Position>().unwrap().0.x == 0.08
                && body.get::<LinearVelocity>().unwrap().0.x == 0.6
        };

        // Host time 0.10 s − 6 steps is local step 8, from before the body was
        // simulated here: nothing to compare with, however far the host has it.
        prop_snapshot(&mut world, gid, -6, 0.5, DVec3::ZERO);
        world.run_system_once(reconcile_predicted_dynamic).unwrap();
        assert!(untouched(&world), "no predicted state for that instant");

        // 0.10 s − 2 steps is local step 12: at rest at the origin on both
        // peers, while the present is 0.08 m on and moving.
        prop_snapshot(&mut world, gid, -2, 0.0, DVec3::ZERO);
        world.run_system_once(reconcile_predicted_dynamic).unwrap();
        assert!(untouched(&world), "the host's earlier rest is not an error");

        // 0.10 s + 2 steps is local step 16, predicted at 0.04 m. The host has
        // it 0.05 m further and 0.3 m/s faster.
        prop_snapshot(&mut world, gid, 2, 0.09, DVec3::new(0.9, 0.0, 0.0));
        world.run_system_once(reconcile_predicted_dynamic).unwrap();
        let blend = crate::ReconcileParams::default().blend;
        let parked = world
            .entity(e)
            .get::<PendingCorrection>()
            .copied()
            .expect("a diverged prediction parks a correction");
        assert!((parked.pos.x - 0.05 * blend).abs() < 1e-6, "got {parked:?}");
        let speed = world.entity(e).get::<LinearVelocity>().unwrap().0.x;
        assert!((speed - (0.6 + 0.3 * blend)).abs() < 1e-6, "got {speed}");
        // The history moved with the correction, so the next snapshot measures
        // only what is left.
        let log = world.resource::<FreePredictedStateLog>();
        let at_16 = log.0[&gid].ring.front().unwrap();
        assert_eq!(at_16.step, 16);
        assert!((at_16.pos.x - (0.04 + 0.05 * f64::from(blend))).abs() < 1e-6);

        // The same snapshot is not compared twice.
        world.run_system_once(reconcile_predicted_dynamic).unwrap();
        let again = world.entity(e).get::<PendingCorrection>().copied().unwrap();
        assert_eq!(again.pos, parked.pos);

        let stats = world.resource::<crate::session::DivergenceStats>();
        assert_eq!(
            stats.bodies[&gid].kind,
            crate::session::PredictionKind::Free
        );
        assert_eq!(stats.bodies[&gid].rebaselines, 0);
    }

    /// A gross error is taken out at once, in pose and velocity, and without
    /// an acknowledged input there is no instant to compare at.
    #[test]
    fn a_grossly_diverged_prop_takes_the_whole_error_at_once() {
        let gid = 0x00BB_0002u64;
        let (mut world, e) = pushed_prop_world(gid);
        world.insert_resource(PredictionStepClock::default());
        prop_snapshot(&mut world, gid, 2, 50.04, DVec3::new(2.6, 0.0, 0.0));
        world.run_system_once(reconcile_predicted_dynamic).unwrap();
        assert_eq!(world.entity(e).get::<Position>().unwrap().0.x, 0.08);

        world.insert_resource(PredictionStepClock {
            anchor: Some((0.10, 14)),
        });
        prop_snapshot(&mut world, gid, 4, 50.06, DVec3::new(2.6, 0.0, 0.0));
        world.run_system_once(reconcile_predicted_dynamic).unwrap();
        // Local step 18 predicted 0.06 m at 0.6 m/s: the host is 50 m on and
        // 2 m/s faster, and the present moves by exactly that.
        let position = world.entity(e).get::<Position>().unwrap().0.x;
        let speed = world.entity(e).get::<LinearVelocity>().unwrap().0.x;
        assert!((position - 50.08).abs() < 1e-9, "got {position}");
        assert!((speed - 2.6).abs() < 1e-6, "got {speed}");
        assert!(
            world.resource::<FreePredictedStateLog>().0[&gid]
                .ring
                .is_empty()
        );
        let stats = world.resource::<crate::session::DivergenceStats>();
        assert_eq!(stats.bodies[&gid].rebaselines, 1);
    }

    /// A client shows a system the host paused as paused, keeps its body
    /// enabled to follow the host, and stops simulating it.
    #[test]
    fn a_system_the_host_paused_is_paused_here_and_follows_the_host() {
        let gid = 0x00BB_0004u64;
        let mut world = World::new();
        world.insert_resource(lunco_core_session::NetworkRole::Client);
        let e = world
            .spawn((
                RigidBody::Dynamic,
                avian3d::prelude::Collider::sphere(0.5),
                lunco_core::GlobalEntityId::from_raw(gid),
            ))
            .id();
        registry_with(&mut world, e, gid);
        // A member this client has not spawned is no error.
        world.insert_resource(crate::session::HostPausedSystems(vec![
            crate::session::HostPausedSystem {
                condition: "structural-crash".into(),
                detail: "it hit the wall".into(),
                members: vec![gid, gid + 1],
            },
        ]));
        world.run_system_once(mirror_host_pauses).unwrap();
        let body = world.entity(e);
        let reason = body.get::<lunco_core::SimulationObjectPaused>().unwrap();
        assert_eq!(reason.detail, "it hit the wall");
        assert!(body.contains::<avian3d::prelude::ColliderDisabled>());
        assert!(!body.contains::<avian3d::prelude::RigidBodyDisabled>());

        let lead = VisualLeadSettings::default();
        assert!(!simulates_owned(true, true, 10, 11, &lead));

        world.init_resource::<lunco_physics::JudgesStructure>();
        world.run_system_once(bind_structural_judgement).unwrap();
        assert!(!world.resource::<lunco_physics::JudgesStructure>().0);
        world.insert_resource(lunco_core_session::NetworkRole::Host);
        world.run_system_once(bind_structural_judgement).unwrap();
        assert!(world.resource::<lunco_physics::JudgesStructure>().0);
    }

    /// A joint that broke on the host is broken here, and stays out of the solver
    /// when this client takes over a body it held.
    #[test]
    fn a_joint_the_host_broke_is_broken_here_and_stays_so() {
        let gid = 0x00BB_0005u64;
        let mut world = World::new();
        world.insert_resource(lunco_core_session::NetworkRole::Client);
        world.add_observer(solve_joints_of_simulated_body);
        let [body0, body1] = [(); 2].map(|_| world.spawn(RigidBody::Kinematic).id());
        let joint = world
            .spawn((
                lunco_physics::PhysicsJointLink { body0, body1 },
                lunco_core::GlobalEntityId::from_raw(gid),
            ))
            .id();
        registry_with(&mut world, joint, gid);
        world.run_system_once(hold_followed_joints).unwrap();
        // A joint this client has not spawned is no error.
        world.insert_resource(crate::session::HostBrokenJoints(vec![gid, gid + 1]));
        world.run_system_once(mirror_host_broken_joints).unwrap();
        assert!(world.entity(joint).contains::<lunco_physics::JointBroken>());

        let reported = world
            .run_system_once(|broken: crate::session::BrokenJoints| {
                crate::session::broken_joint_ids(&broken)
            })
            .unwrap();
        assert_eq!(reported, [gid]);

        world.entity_mut(body1).insert(RigidBody::Dynamic);
        world.flush();
        assert!(!world.entity(joint).contains::<FollowedJoint>());
        assert!(world.entity(joint).contains::<JointDisabled>());
    }

    /// A steady turn of the velocity continues, by the smaller of the two last
    /// changes; a bounce, an impact or a gap in the snapshots does not.
    #[test]
    fn only_a_steady_turn_of_the_velocity_continues() {
        let after = |speeds: [(f64, f64); 3]| {
            let buffer = speeds
                .into_iter()
                .map(|(gen_t, up)| InterpSample {
                    gen_t,
                    pos: Vec3::ZERO,
                    rot: Quat::IDENTITY,
                    pos_world: GridPos(DVec3::ZERO),
                    lv: DVec3::new(100.0, up, 0.0),
                    av: DVec3::ZERO,
                    last_input_seq: 0,
                    input_steps: 0,
                })
                .collect();
            crosswise_acceleration(&buffer).y
        };
        assert!((after([(1.0, 0.1), (1.05, 0.05), (1.1, 0.0)]) + 1.0).abs() < 1e-3);
        assert!((after([(1.0, 0.075), (1.05, 0.05), (1.1, 0.0)]) + 0.5).abs() < 1e-3);
        assert_eq!(after([(1.0, 0.0), (1.05, 0.05), (1.1, 0.0)]), 0.0);
        assert_eq!(after([(1.0, 2.0), (1.05, 1.0), (1.1, 0.0)]), 0.0);
        assert_eq!(after([(0.5, 0.1), (1.05, 0.05), (1.1, 0.0)]), 0.0);
    }

    /// The step clock counts steps from its pair, and the pair is dropped
    /// once this client simulates nothing.
    #[test]
    fn the_step_clock_holds_while_this_client_simulates_a_body() {
        let tick = 1.0 / 60.0;
        assert_eq!(PredictionStepClock::default().step_at(0.1, tick), None);
        let clock = PredictionStepClock {
            anchor: Some((10.0, 600)),
        };
        assert_eq!(clock.step_at(10.0, tick), Some(600));
        assert_eq!(clock.step_at(10.0 + 3.0 * tick, tick), Some(603));
        assert_eq!(clock.step_at(10.0 - 3.0 * tick, tick), Some(597));

        let mut world = World::new();
        world.insert_resource(clock);
        let prop = world.spawn(lunco_core_session::PredictedDynamic).id();
        world
            .run_system_once(forget_step_clock_when_following)
            .unwrap();
        assert!(world.resource::<PredictionStepClock>().anchor.is_some());
        world.despawn(prop);
        world
            .run_system_once(forget_step_clock_when_following)
            .unwrap();
        assert!(world.resource::<PredictionStepClock>().anchor.is_none());
    }

    /// Each step of a body simulated here is recorded with the correction that
    /// is still parked, and the history ends when the body is followed again.
    #[test]
    fn a_simulated_prop_records_each_step_until_it_is_followed_again() {
        let gid = 0x00BB_0003u64;
        let mut world = World::new();
        world.init_resource::<FreePredictedStateLog>();
        world.insert_resource(PredictionStep(7));
        world.insert_resource(lunco_core_session::NetworkRole::Client);
        let e = world
            .spawn((
                Position(DVec3::new(1.0, 0.0, 0.0)),
                Rotation::default(),
                LinearVelocity(Vec3::new(0.5, 0.0, 0.0)),
                AngularVelocity::default(),
                PendingCorrection {
                    pos: Vec3::new(0.25, 0.0, 0.0),
                    rot: Quat::IDENTITY,
                },
                lunco_core::GlobalEntityId::from_raw(gid),
                lunco_core_session::PredictedDynamic,
            ))
            .id();
        world.run_system_once(record_free_predicted_state).unwrap();
        let state = *world.resource::<FreePredictedStateLog>().0[&gid]
            .ring
            .back()
            .unwrap();
        assert_eq!(state.step, 7);
        assert_eq!(state.pos.x, 1.25);
        assert_eq!(state.lv.x, 0.5);

        // Asleep, it does not move by the velocity it still carries.
        world.entity_mut(e).insert(avian3d::prelude::Sleeping);
        world.run_system_once(record_free_predicted_state).unwrap();
        let state = *world.resource::<FreePredictedStateLog>().0[&gid]
            .ring
            .back()
            .unwrap();
        assert_eq!(state.lv, DVec3::ZERO);

        world
            .entity_mut(e)
            .remove::<lunco_core_session::PredictedDynamic>();
        world.run_system_once(record_free_predicted_state).unwrap();
        assert!(world.resource::<FreePredictedStateLog>().0.is_empty());
    }

    /// A body simulated beside the driven one goes back to following the host
    /// when it rests on both peers; a vehicle, and a body left without a
    /// driven one, go back at once.
    #[test]
    fn a_pushed_prop_follows_the_host_again_once_it_rests() {
        let rest = (0.02, 0.05);
        let rolling = (0.8, 0.1);
        assert!(hands_back(true, false, rest, Some(rest)));
        assert!(hands_back(true, false, rest, None));
        assert!(!hands_back(true, false, rolling, Some(rest)));
        assert!(!hands_back(true, false, rest, Some(rolling)));
        assert!(!hands_back(true, false, (0.0, 0.5), Some(rest)));
        assert!(hands_back(true, true, rolling, Some(rolling)));
        assert!(hands_back(false, false, rolling, Some(rolling)));
    }

    /// A world with one owned body at `present_x` whose predicted history says it
    /// was at `0.1 * step` metres after each of the local steps 5..=20, and whose
    /// input seq 1 was first integrated by local step 5.
    fn held_input_world(gid: u64, present_x: f32) -> (World, Entity) {
        let mut world = World::new();
        world.init_resource::<InterpBuffers>();
        world.init_resource::<crate::wheel_spin::WheelSpinBuffers>();
        world.init_resource::<PredictedStateLog>();
        world.init_resource::<lunco_core_session::OwnedInputLog>();
        world.init_resource::<crate::session::DivergenceStats>();
        world.init_resource::<lunco_core_runtime::SimulationTimeline>();
        world.init_resource::<InputLead>();
        world.init_resource::<PredictionStepClock>();
        let e = world
            .spawn((
                Transform::from_xyz(present_x, 0.0, 0.0),
                Position::default(),
                Rotation::default(),
                LinearVelocity::default(),
                AngularVelocity::default(),
                lunco_core::GlobalEntityId::from_raw(gid),
                lunco_core_session::OwnedLocally,
                lunco_core_session::NetReplicate,
            ))
            .id();
        registry_with(&mut world, e, gid);
        let mut log = world.resource_mut::<lunco_core_session::OwnedInputLog>();
        let entry = log.0.entry(gid).or_default();
        entry.next_seq = 1;
        entry.integrated.push_back((1, 5));
        let mut hist = world.resource_mut::<PredictedStateLog>();
        let ring = &mut hist.0.entry(gid).or_default().ring;
        for step in 5..=20u64 {
            ring.push_back(PredictedState {
                step,
                pos: Vec3::new(0.1 * step as f32, 0.0, 0.0),
                rot: Quat::IDENTITY,
                lv: DVec3::new(6.0, 0.0, 0.0),
                av: DVec3::ZERO,
            });
        }
        (world, e)
    }

    fn held_input_snapshot(world: &mut World, gid: u64, gen_t: f64, input_steps: u32, x: f32) {
        world
            .resource_mut::<InterpBuffers>()
            .0
            .entry(gid)
            .or_default()
            .push_back(InterpSample {
                gen_t,
                pos: Vec3::new(x, 0.0, 0.0),
                rot: Quat::IDENTITY,
                pos_world: GridPos(DVec3::new(f64::from(x), 0.0, 0.0)),
                lv: DVec3::new(6.0, 0.0, 0.0),
                av: DVec3::ZERO,
                last_input_seq: 1,
                input_steps,
            });
    }

    /// While one input is held no new seq is acknowledged, yet every snapshot is
    /// compared: it is placed on this peer's own timeline by the number of steps
    /// the host has integrated the input. A matching state is left alone however
    /// far the present has moved on; a diverged one is corrected once, because the
    /// correction also moves the recorded history.
    #[test]
    fn reconcile_compares_the_same_instant_while_an_input_is_held() {
        let gid = 0x00DD_0001u64;
        let (mut world, e) = held_input_world(gid, 2.0);

        // Ten host steps of seq 1 = local step 14, predicted at 1.4 m.
        held_input_snapshot(&mut world, gid, 0.10, 10, 1.4);
        world.run_system_once(reconcile_owned_prediction).unwrap();
        assert!(
            world.entity(e).get::<PendingCorrection>().is_none(),
            "a prediction that matches the host at the same instant is not corrected"
        );
        assert_eq!(
            world.resource::<PredictionStepClock>().anchor,
            Some((0.10, 14)),
            "the snapshot's host time is paired with the local step it shows"
        );

        // Twelve host steps = local step 16, predicted at 1.6 m, host at 1.8 m.
        held_input_snapshot(&mut world, gid, 0.15, 12, 1.8);
        world.run_system_once(reconcile_owned_prediction).unwrap();
        let parked = world
            .entity(e)
            .get::<PendingCorrection>()
            .copied()
            .expect("a diverged prediction parks a correction");
        let blend = crate::ReconcileParams::default().blend;
        assert!((parked.pos.x - 0.2 * blend).abs() < 1e-5, "got {parked:?}");

        // The same host state seen two steps later measures only what is left.
        held_input_snapshot(&mut world, gid, 0.20, 14, 2.0);
        world.run_system_once(reconcile_owned_prediction).unwrap();
        let parked_again = world.entity(e).get::<PendingCorrection>().copied().unwrap();
        let left = 0.2 * (1.0 - blend);
        assert!(
            (parked_again.pos.x - parked.pos.x - left * blend).abs() < 1e-5,
            "the second correction covers the remaining error only; got {parked_again:?}"
        );
    }

    /// A snapshot that still acknowledges the older input is not compared with a
    /// local state that already integrated a newer one.
    #[test]
    fn reconcile_skips_a_snapshot_the_newer_input_has_not_reached() {
        let gid = 0x00DD_0002u64;
        let (mut world, e) = held_input_world(gid, 2.0);
        {
            let mut log = world.resource_mut::<lunco_core_session::OwnedInputLog>();
            let entry = log.0.get_mut(&gid).unwrap();
            entry.next_seq = 2;
            entry.integrated.push_back((2, 8));
        }
        // Six host steps of seq 1 = local step 10, after this peer applied seq 2.
        held_input_snapshot(&mut world, gid, 0.10, 6, 5.0);
        world.run_system_once(reconcile_owned_prediction).unwrap();
        assert!(world.entity(e).get::<PendingCorrection>().is_none());
        assert!(
            world
                .resource::<crate::session::DivergenceStats>()
                .bodies
                .is_empty(),
            "an incomparable snapshot is not a divergence sample"
        );
    }

    /// **The re-possession bug, client side (review N1).** A snapshot still carrying
    /// the PREVIOUS owner's input ack — in flight, or already sitting in
    /// `InterpBuffers`, when we took possession — must not be latched as
    /// `last_reconciled`. If it is, every ack from OUR seq stream (which restarts at
    /// is less than or equal to it, and this system early-returns forever. The rover
    /// we are driving is never reconciled again and drifts without bound. The host
    /// resets the watermark on handover; this guard covers the in-flight window
    /// between the two and keeps a `Snap` reachable.
    #[test]
    fn stale_ack_from_a_previous_owner_does_not_kill_reconciliation() {
        let mut world = World::new();
        world.init_resource::<InterpBuffers>();
        world.init_resource::<crate::wheel_spin::WheelSpinBuffers>();
        world.init_resource::<InputLead>();
        world.init_resource::<PredictionStepClock>();
        world.init_resource::<lunco_core_runtime::SimulationTimeline>();
        world.init_resource::<PredictedStateLog>();
        world.init_resource::<lunco_core_session::OwnedInputLog>();
        world.init_resource::<crate::session::DivergenceStats>();

        let gid = 0x00CC_0001u64;
        let e = world
            .spawn((
                Transform::default(),
                Position::default(),
                Rotation::default(),
                LinearVelocity::default(),
                AngularVelocity::default(),
                lunco_core::GlobalEntityId::from_raw(gid),
                lunco_core_session::OwnedLocally,
                lunco_core_session::NetReplicate,
            ))
            .id();
        registry_with(&mut world, e, gid);

        // WE have emitted exactly one input (seq 1) — we just possessed this rover.
        world
            .resource_mut::<lunco_core_session::OwnedInputLog>()
            .0
            .entry(gid)
            .or_default()
            .next_seq = 1;
        // …and its fifth local step was the first to integrate that input.
        world
            .resource_mut::<lunco_core_session::OwnedInputLog>()
            .0
            .entry(gid)
            .or_default()
            .integrated
            .push_back((1, 5));
        world
            .resource_mut::<PredictedStateLog>()
            .0
            .entry(gid)
            .or_default()
            .ring
            .push_back(PredictedState {
                step: 5,
                pos: Vec3::ZERO,
                rot: Quat::IDENTITY,
                lv: DVec3::ZERO,
                av: DVec3::ZERO,
            });

        // A stale snapshot arrives still advertising the PREVIOUS owner's seq 5000.
        world
            .resource_mut::<InterpBuffers>()
            .0
            .entry(gid)
            .or_default()
            .push_back(InterpSample {
                gen_t: 0.0,
                pos: Vec3::new(100.0, 0.0, 0.0),
                rot: Quat::IDENTITY,
                pos_world: GridPos(DVec3::new(100.0, 0.0, 0.0)),
                lv: DVec3::ZERO,
                av: DVec3::ZERO,
                last_input_seq: 5000,
                input_steps: 1,
            });
        world.run_system_once(reconcile_owned_prediction).unwrap();

        // It must have been IGNORED — not latched as `last_reconciled`.
        assert_eq!(
            world.resource::<PredictedStateLog>().0[&gid].last_reconciled,
            0,
            "an ack above the highest seq we ever minted is not ours; latching it \
             disables this system permanently"
        );

        // Now OUR ack (seq 1) lands, with authority 100 m away → the Snap path, which
        // the stale ack would otherwise have made unreachable for the whole session.
        world
            .resource_mut::<InterpBuffers>()
            .0
            .entry(gid)
            .or_default()
            .push_back(InterpSample {
                gen_t: 0.1,
                pos: Vec3::new(100.0, 0.0, 0.0),
                rot: Quat::IDENTITY,
                pos_world: GridPos(DVec3::new(100.0, 0.0, 0.0)),
                lv: DVec3::ZERO,
                av: DVec3::ZERO,
                last_input_seq: 1,
                input_steps: 1,
            });
        world.run_system_once(reconcile_owned_prediction).unwrap();

        assert_eq!(
            world.resource::<PredictedStateLog>().0[&gid].last_reconciled,
            1
        );
        let p = world.entity(e).get::<Position>().unwrap().0;
        assert!(
            (p.x - 100.0).abs() < 1e-4,
            "the gross-desync snap must still fire for the new owner; got {p:?}"
        );
        // …and the rebaseline was counted + announced rather than being silent (N3).
        assert_eq!(
            world.resource::<crate::session::DivergenceStats>().bodies[&gid].rebaselines,
            1
        );
    }
}

/// [`replay_input_frames`] against the real solver, its clocks and the real
/// control owner: what a replay may change and what it must hand back.
#[cfg(test)]
mod replay_clock_tests {
    use super::*;
    use avian3d::prelude::{PhysicsPlugins, SubstepCount};
    use bevy::asset::AssetApp;
    use bevy::time::TimeUpdateStrategy;
    use lunco_core_session::{InputFrame, PortControlAction};
    use std::time::Duration;

    const DRIVER: lunco_command_contracts::SessionId = lunco_command_contracts::SessionId(7);
    const GID: u64 = 20;

    /// Solver steps taken, live and replayed.
    #[derive(Resource, Default)]
    struct Solved(u32);

    /// Makes the replayed exchange raise a terminal fault.
    #[derive(Resource, Default)]
    struct FaultingExchange(bool);

    fn count_solver_step(mut solved: ResMut<Solved>) {
        solved.0 += 1;
    }

    fn fault_the_exchange(
        faulting: Res<FaultingExchange>,
        mut faults: ResMut<lunco_core::RuntimeFaults>,
    ) {
        if faulting.0 {
            faults.raise(
                "replay-test-exchange",
                None,
                "exchange",
                "the exchange failed",
            );
        }
    }

    /// A client that has run a few live ticks and holds one driven endpoint.
    fn replay_app() -> (App, Entity) {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(bevy::transform::TransformPlugin)
            .add_plugins(bevy::asset::AssetPlugin::default())
            .init_asset::<bevy::mesh::Mesh>()
            .add_plugins(bevy::diagnostic::DiagnosticsPlugin)
            .add_plugins(PhysicsPlugins::default())
            .add_plugins(lunco_cosim::CoSimPlugin)
            .insert_resource(SubstepCount(lunco_physics::DEFAULT_SUBSTEP_COUNT))
            .insert_resource(Time::<Fixed>::from_hz(64.0))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
                1.0 / 64.0,
            )))
            .init_resource::<lunco_core_runtime::RollbackInProgress>()
            .init_resource::<lunco_core_session::SessionRegistry>()
            .init_resource::<lunco_core::RuntimeFaults>()
            .init_resource::<Solved>()
            .init_resource::<FaultingExchange>()
            .add_systems(PhysicsSchedule, count_solver_step.ambiguous_with_all())
            .add_systems(
                lunco_core_runtime::RollbackReplay,
                fault_the_exchange.ambiguous_with_all(),
            );
        app.finish();
        app.cleanup();
        let target = app
            .world_mut()
            .spawn((
                lunco_core::GlobalEntityId::from_raw(GID),
                lunco_port_core::InputPorts::new(&["steer", "throttle"]),
                RigidBody::Dynamic,
            ))
            .id();
        app.world_mut()
            .resource_mut::<lunco_core_session::SessionRegistry>()
            .claim(DRIVER, GID)
            .unwrap();
        for _ in 0..4 {
            app.update();
        }
        (app, target)
    }

    /// One recorded write of the driver at producer tick `tick`, with the
    /// controller levels it left.
    fn frame(seq: u32, tick: u64, port: &str, steer: f64, throttle: f64) -> InputFrame {
        let levels = vec![
            ("steer".to_owned(), steer),
            ("throttle".to_owned(), throttle),
        ];
        InputFrame {
            seq,
            tick,
            producer: DRIVER,
            action: PortControlAction::Writes(vec![(
                port.to_owned(),
                if port == "steer" { steer } else { throttle },
            )]),
            control_levels: levels.clone(),
            input_values: levels,
        }
    }

    /// The live clocks a replay borrows, and the solver steps so far.
    fn clocks(app: &App) -> (Duration, Duration, Duration, Duration, Duration, bool) {
        let world = app.world();
        (
            world.resource::<Time>().elapsed(),
            world.resource::<Time>().delta(),
            world.resource::<Time<Physics>>().elapsed(),
            world.resource::<Time<Substeps>>().elapsed(),
            world.resource::<Time<Substeps>>().delta(),
            world.resource::<lunco_core_runtime::RollbackInProgress>().0,
        )
    }

    fn solved(app: &App) -> u32 {
        app.world().resource::<Solved>().0
    }

    #[test]
    fn a_completed_replay_steps_once_per_physical_tick_and_returns_the_clocks() {
        let (mut app, target) = replay_app();
        let (before, steps) = (clocks(&app), solved(&app));
        assert!(before.2 > Duration::ZERO, "the live physics clock has run");
        // Two partial writes of one producer tick, then two more ticks.
        let frames = [
            frame(1, 11, "throttle", 0.0, 0.5),
            frame(2, 11, "steer", 0.25, 0.5),
            frame(3, 12, "throttle", 0.25, 0.75),
            frame(4, 13, "steer", -0.5, 0.75),
        ];
        let ticks = replay_input_frames(app.world_mut(), target, &frames).unwrap();
        assert_eq!(
            ticks,
            ReplayedTicks {
                replayed: 3,
                recorded: 3
            }
        );
        assert_eq!(solved(&app), steps + 3);
        assert_eq!(clocks(&app), before);
        let inputs = app
            .world()
            .get::<lunco_port_core::InputPorts>(target)
            .unwrap();
        assert_eq!((inputs.cmd("steer"), inputs.cmd("throttle")), (-0.5, 0.75));
    }

    #[test]
    fn a_refused_frame_stops_the_replay_and_returns_the_clocks() {
        let (mut app, target) = replay_app();
        let (before, steps) = (clocks(&app), solved(&app));
        let mut foreign = frame(2, 12, "throttle", 0.0, 1.0);
        foreign.input_values.push(("winch".to_owned(), 1.0));
        let frames = [
            frame(1, 11, "throttle", 0.0, 0.5),
            foreign,
            frame(3, 13, "throttle", 0.0, 0.25),
        ];
        let error = replay_input_frames(app.world_mut(), target, &frames).unwrap_err();
        assert!(error.contains("different input surface"), "{error}");
        assert_eq!(
            solved(&app),
            steps + 1,
            "only the tick before the refusal ran"
        );
        assert_eq!(clocks(&app), before);
        assert_eq!(
            app.world()
                .get::<lunco_port_core::InputPorts>(target)
                .unwrap()
                .cmd("throttle"),
            0.5
        );
    }

    #[test]
    fn a_faulted_exchange_stops_the_replay_before_the_solver() {
        let (mut app, target) = replay_app();
        let (before, steps) = (clocks(&app), solved(&app));
        app.world_mut().resource_mut::<FaultingExchange>().0 = true;
        let frames = [
            frame(1, 11, "throttle", 0.0, 0.5),
            frame(2, 12, "throttle", 0.0, 0.75),
        ];
        let error = replay_input_frames(app.world_mut(), target, &frames).unwrap_err();
        assert!(error.contains("replay-test-exchange"), "{error}");
        assert_eq!(
            solved(&app),
            steps,
            "no solver step follows a faulted exchange"
        );
        assert_eq!(clocks(&app), before);
    }
}

/// **Platform-semantics regression guard for `drive_kinematic_proxies`** (was the
/// Step-1 probe; kept because the velocity-drive design *depends* on these avian
/// 0.6.1 facts staying true across upgrades). Two questions the design rides on:
///
///  * **P1** — a `Kinematic` body with `LinearVelocity = v` advances `Position`
///    by exactly `v·h` per fixed tick. If true we can steer a proxy purely by
///    *setting velocity* each tick (`v = (target − pos)/h`) instead of teleporting
///    its Transform, so its motion is a real velocity the solver knows about.
///  * **P2** — that velocity **enters contact resolution**: a kinematic body
///    moving into a `Dynamic` body *pushes* it. This is the payoff — a remote
///    rover proxy driven by velocity will shove a locally-predicted prop (ball /
///    crate) crisply in the same frame, instead of interpenetrating and being
///    resolved by overlap-pushout alone (the source of the contact buzz).
///
/// Runs the real solver headlessly (no window) with the authoritative
/// [`lunco_physics::DEFAULT_SUBSTEP_COUNT`] to match the app. Deterministic
/// stepping via [`TimeUpdateStrategy::ManualDuration`] so
/// each `app.update()` is exactly one fixed tick. Asserts platform behavior, not
/// our code — if it ever fails after an avian bump, the velocity-drive needs review.
#[cfg(test)]
mod avian_kinematic_probe {
    use super::*;
    use avian3d::prelude::{Collider, Gravity, PhysicsPlugins, SubstepCount};
    use bevy::asset::AssetApp;
    use bevy::time::TimeUpdateStrategy;
    use std::time::Duration;

    const HZ: f64 = 64.0;
    const H: f64 = 1.0 / HZ;

    fn headless_physics_app() -> App {
        let mut app = App::new();
        app.add_plugins(MinimalPlugins)
            .add_plugins(bevy::transform::TransformPlugin)
            // avian's collider cache touches Mesh assets + `AssetEvent<Mesh>`;
            // register them so its systems' message readers validate headless.
            .add_plugins(bevy::asset::AssetPlugin::default())
            .init_asset::<bevy::mesh::Mesh>()
            // avian's `bevy_diagnostic`/`debug-plugin` features insert their
            // diagnostics resources (e.g. `ColliderTreeDiagnostics`) only when
            // bevy's `DiagnosticsPlugin` is present.
            .add_plugins(bevy::diagnostic::DiagnosticsPlugin)
            .add_plugins(PhysicsPlugins::default())
            .insert_resource(SubstepCount(lunco_physics::DEFAULT_SUBSTEP_COUNT))
            // No gravity — isolate kinematic integration / contact push from fall.
            .insert_resource(Gravity(Vec3::ZERO))
            // Fixed step == H, and advance virtual time by exactly H per update:
            // one — and only one — physics tick per `app.update()`, no wall clock.
            .insert_resource(Time::<Fixed>::from_hz(HZ))
            .insert_resource(TimeUpdateStrategy::ManualDuration(Duration::from_secs_f64(
                H,
            )));
        // `app.run()` calls these; bare `app.update()` does not. avian inserts its
        // diagnostics resources (`ColliderTreeDiagnostics`, …) in `finish`.
        app.finish();
        app.cleanup();
        app
    }

    fn step(app: &mut App, ticks: usize) {
        for _ in 0..ticks {
            app.update();
        }
    }

    /// P1: a kinematic body advances `Position` by exactly `v·h` **per fixed
    /// tick**. Measured as the steady-state delta across a span of K ticks (after
    /// a few warmup ticks) — this isolates the per-tick integration rate and
    /// sidesteps the one-tick spawn/prepare lag (the first `update()` syncs
    /// Transform→Position without integrating, so absolute Position == v·h·(N−1)).
    /// The per-tick *rate* is the invariant `drive_kinematic_proxies` relies on.
    #[test]
    fn kinematic_advances_position_by_v_times_h() {
        let mut app = headless_physics_app();
        let v = Vec3::new(2.0, 0.0, 0.0); // 2 m/s +x
        let e = app
            .world_mut()
            .spawn((
                RigidBody::Kinematic,
                Position::default(),
                Rotation::default(),
                LinearVelocity(v),
                AngularVelocity::default(),
                Transform::default(),
                GlobalTransform::default(),
            ))
            .id();

        step(&mut app, 4); // warmup past the spawn/prepare tick
        let p0 = app.world().entity(e).get::<Position>().unwrap().0;
        let k = 10;
        step(&mut app, k);
        let p1 = app.world().entity(e).get::<Position>().unwrap().0;

        let expected = v.as_dvec3() * (H * k as f64);
        // Tolerance ~1e-6 m: the authoritative substep count splits h into
        // integer-nanosecond substeps. The advance is therefore v·h modulo
        // substep-time rounding —
        // exact for our purposes (nanometres over a 60 Hz tick).
        assert!(
            ((p1 - p0) - expected).length() < 1e-6,
            "P1: kinematic should advance v·h per tick; {k}-tick delta expected \
             {expected:?}, got {:?}",
            p1 - p0
        );
    }

    /// P2: a kinematic pusher moving +x, starting *clear* of a dynamic target,
    /// drives that target +x once it makes contact (and the target gains +x
    /// velocity). Starting separated rules out penetration-recovery as the cause.
    #[test]
    fn kinematic_velocity_pushes_dynamic_body() {
        let mut app = headless_physics_app();
        // Two unit spheres (r=0.5 → contact at centre-distance 1.0). Pusher at x=0
        // moving +x at 3 m/s; target at x=1.2 (0.2 m clear gap). Over 30 ticks the
        // pusher travels ~1.4 m, so it reaches and shoves the target.
        let _pusher = app
            .world_mut()
            .spawn((
                RigidBody::Kinematic,
                Collider::sphere(0.5),
                Position(bevy::math::DVec3::new(0.0, 0.0, 0.0)),
                Rotation::default(),
                LinearVelocity(Vec3::new(3.0, 0.0, 0.0)),
                AngularVelocity::default(),
                Transform::default(),
                GlobalTransform::default(),
            ))
            .id();
        let target = app
            .world_mut()
            .spawn((
                RigidBody::Dynamic,
                Collider::sphere(0.5),
                Position(bevy::math::DVec3::new(1.2, 0.0, 0.0)),
                Rotation::default(),
                LinearVelocity::default(),
                AngularVelocity::default(),
                Transform::default(),
                GlobalTransform::default(),
            ))
            .id();

        let x0 = app.world().entity(target).get::<Position>().unwrap().0.x;
        step(&mut app, 30);
        let pos = app.world().entity(target).get::<Position>().unwrap().0;
        let vel = app
            .world()
            .entity(target)
            .get::<LinearVelocity>()
            .unwrap()
            .0;

        assert!(
            pos.x > x0 + 0.1,
            "P2: kinematic pusher should drive the dynamic target +x via contact; \
             x0={x0}, now={}",
            pos.x
        );
        assert!(
            vel.x > 0.0,
            "P2: dynamic target should gain +x velocity from the kinematic contact; got {vel:?}"
        );
    }
}

/// Step 1.8 — pure-function tests for the curve evaluator and the angular-velocity
/// helper that `drive_kinematic_proxies` relies on. No solver, no app.
#[cfg(test)]
mod step1_curve_tests {
    use super::*;

    fn sample(gen_t: f64, pos: DVec3, lv: DVec3, rot: Quat) -> InterpSample {
        InterpSample {
            gen_t,
            pos: pos.as_vec3(),
            rot,
            pos_world: GridPos(pos),
            lv,
            av: DVec3::ZERO,
            last_input_seq: 0,
            input_steps: 1,
        }
    }

    /// Hermite hits the sample positions exactly at the bracket endpoints.
    #[test]
    fn hermite_matches_endpoints() {
        let mut buf = VecDeque::new();
        buf.push_back(sample(
            0.0,
            DVec3::new(0.0, 0.0, 0.0),
            DVec3::X,
            Quat::IDENTITY,
        ));
        buf.push_back(sample(
            1.0,
            DVec3::new(5.0, 0.0, 0.0),
            DVec3::X,
            Quat::IDENTITY,
        ));

        let (p0, _, _, _) = sample_curve(&buf, 0.0).unwrap();
        let (p1, _, _, _) = sample_curve(&buf, 1.0).unwrap();
        assert!(
            (p0.0 - DVec3::new(0.0, 0.0, 0.0)).length() < 1e-9,
            "start: {p0:?}"
        );
        assert!(
            (p1.0 - DVec3::new(5.0, 0.0, 0.0)).length() < 1e-9,
            "end: {p1:?}"
        );
    }

    /// Constant velocity (`p1 = p0 + v·span`, equal end tangents) ⇒ Hermite is
    /// exactly the straight line: the midpoint is the geometric midpoint.
    #[test]
    fn hermite_constant_velocity_is_linear() {
        let v = DVec3::new(2.0, 0.0, 0.0);
        let mut buf = VecDeque::new();
        buf.push_back(sample(0.0, DVec3::ZERO, v, Quat::IDENTITY));
        buf.push_back(sample(1.0, DVec3::new(2.0, 0.0, 0.0), v, Quat::IDENTITY)); // p0 + v·1

        let (mid, _, _, _) = sample_curve(&buf, 0.5).unwrap();
        assert!(
            (mid.0 - DVec3::new(1.0, 0.0, 0.0)).length() < 1e-9,
            "constant-v midpoint should be linear; got {mid:?}"
        );
    }

    /// Starved (t past newest sample) glides along velocity, distance-capped.
    #[test]
    fn starved_extrapolates_then_caps() {
        let mut buf = VecDeque::new();
        buf.push_back(sample(
            0.0,
            DVec3::ZERO,
            DVec3::new(1.0, 0.0, 0.0),
            Quat::IDENTITY,
        ));

        // Small overshoot within both caps: linear glide = v·dt.
        let (p, _, _, _) = sample_curve(&buf, 0.1).unwrap();
        assert!(
            (p.0 - DVec3::new(0.1, 0.0, 0.0)).length() < 1e-9,
            "glide: {p:?}"
        );

        // Far past: time cap (0.25) then distance cap (8.0) bound it — here time
        // cap binds first (1 m/s × 0.25 s = 0.25 m).
        let (far, _, _, _) = sample_curve(&buf, 100.0).unwrap();
        assert!(
            far.0.x <= INTERP_MAX_EXTRAP_DIST + 1e-9,
            "distance cap: {far:?}"
        );
        assert!(
            (far.0.x - 0.25).abs() < 1e-9,
            "time cap should bind: {far:?}"
        );
    }

    /// Empty buffer ⇒ nothing to sample.
    #[test]
    fn empty_buffer_is_none() {
        let buf: VecDeque<InterpSample> = VecDeque::new();
        assert!(sample_curve(&buf, 0.0).is_none());
    }

    /// ω = 0 when orientation already matches.
    #[test]
    fn ang_vel_identity_is_zero() {
        let q = Quat::from_rotation_y(0.7);
        let w = ang_vel_to_track(q, q, 1.0 / 64.0);
        assert!(w.length() < 1e-9, "no rotation ⇒ ω≈0; got {w:?}");
    }

    /// 90° about +Y over h ⇒ ω ≈ (0, (π/2)/h, 0).
    #[test]
    fn ang_vel_quarter_turn_about_y() {
        let h = 1.0 / 64.0;
        let w = ang_vel_to_track(
            Quat::IDENTITY,
            Quat::from_rotation_y(std::f32::consts::FRAC_PI_2),
            h,
        );
        let expected = (std::f64::consts::FRAC_PI_2) / h;
        assert!(
            w.x.abs() < 1e-6 && w.z.abs() < 1e-6,
            "axis should be +Y; got {w:?}"
        );
        assert!(
            (w.y - expected).abs() < 1e-4,
            "ω.y expected {expected}; got {}",
            w.y
        );
    }

    /// `w < 0` branch: a quaternion equal to `−q` is the same orientation; the
    /// helper must take the SHORT arc (90°, +Y), not the long way (270°, −Y).
    #[test]
    fn ang_vel_takes_shortest_arc() {
        let h = 1.0 / 64.0;
        // −(90° about +Y): same orientation, but raw w = −cos(45°) < 0.
        let s = std::f32::consts::FRAC_PI_2 / 2.0; // 45°
        let neg = Quat::from_xyzw(0.0, -s.sin(), 0.0, -s.cos());
        let w = ang_vel_to_track(Quat::IDENTITY, neg, h);
        let expected = (std::f64::consts::FRAC_PI_2) / h; // short arc magnitude
        assert!(w.y > 0.0, "short arc should be +Y; got {w:?}");
        assert!(
            (w.y - expected).abs() < 1e-4,
            "ω.y short-arc expected {expected}; got {}",
            w.y
        );
    }
}

#[cfg(test)]
mod lifetime_tests {
    use super::*;
    use bevy::ecs::system::RunSystemOnce;
    #[test]
    fn teardown_drops_gid_histories_and_preserves_settings() {
        let mut world = World::new();
        let mut buffers = InterpBuffers::default();
        buffers.0.insert(7, VecDeque::new());
        world.insert_resource(buffers);
        let mut predicted = PredictedStateLog::default();
        // Empty per-gid history still establishes a retained owner slot.
        predicted.0.insert(7, BodyPredictionLog::default());
        world.insert_resource(predicted);
        world.init_resource::<AssemblyHistory>();
        world.init_resource::<ProxyPlaybackClock>();
        world.init_resource::<crate::session::IncomingSnapshots>();
        let mut divergence = crate::session::DivergenceStats::default();
        divergence.warn_m = 3.0;
        divergence
            .bodies
            .insert(7, crate::session::BodyDivergence::default());
        world.insert_resource(divergence);
        world.run_system_once(reset_prediction_scene).unwrap();
        assert!(world.resource::<InterpBuffers>().0.is_empty());
        assert!(world.resource::<PredictedStateLog>().0.is_empty());
        assert!(
            world
                .resource::<crate::session::DivergenceStats>()
                .bodies
                .is_empty()
        );
        assert_eq!(
            world.resource::<crate::session::DivergenceStats>().warn_m,
            3.0
        );
    }
}
