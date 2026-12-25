//! The clock tree (architecture doc 19 — T5 / §11): many clocks as a tree of affine
//! children of a few roots, plus per-object/selection/project playback.
//!
//! A **`TimeDomain`** is an affine child of a parent clock — `local_t = offset +
//! scale·parent_t` (USD `LayerOffset`). Floating clocks are debt; *rooted* clocks are
//! free — independently controllable yet always convertible back to a root.
//!
//! Node kinds:
//! * **Root** ([`ClockRoot`]) — where raw time ENTERS the tree: `Tick` (the
//!   deterministic `SimTick` master — freezes on pause) and `Wall` (`Time<Real>` —
//!   never freezes).
//! * **Derived** — `TimeDomain` alone. `local_t = offset + scale·parent_t`. Rigidly
//!   follows the parent. *"Speed only the factory" = a derived clock, `scale = 100`.*
//! * **Driven** — `TimeDomain` + [`Playback`]. Its own **playhead**, advanced by the
//!   *parent's* delta when playing, but seek/pause/replay/loop independently. *"Replay
//!   this object" = a driven clock, `head = start`, `mode = Playing`.*
//!
//! **Pause propagates for free, with no flag** (doc §11a): if a parent stops advancing,
//! `parent_t` is constant, so the whole subtree is constant.
//! `CelestialTime` is an affine child of the deterministic world-time root.
//! [`SetCelestialClock`] changes only its rate or epoch offset; it cannot detach from
//! the physical timeline.
//!
//! Bindings: an entity carries a [`TimeBinding`] to a clock entity; absent ⇒ the sim
//! clock. An explicit binding must resolve in [`ResolvedDomains`]; its owner reports an
//! unavailable domain instead of silently changing clocks. Per-project / per-selection /
//! per-object are just different bound sets of the same machinery.
//!
//! Resolution is split into pure functions ([`derived_local_t`], [`step_playhead`],
//! [`resolve_clocks`]) so the math is unit-tested headless; the Bevy system
//! [`advance_and_resolve_domains`] snapshots the clock components once per frame,
//! resolves the tree, and fills [`ResolvedDomains`] with a `{ t, dt }` sample per clock.

use std::collections::HashMap;

use bevy::ecs::system::SystemParam;
use bevy::prelude::*;

use lunco_command_contracts::{Ack, OpId};
use lunco_core::{Command, on_command, register_commands};

use crate::{CelestialTime, SimulationPresentationTime, TransportMode, WorldTime};

/// Coupling class of a domain (doc §5). Informational in v1 (the sampler is a pure
/// Tier-1 consumer); a future co-sim layer keys causal domains on communication
/// points rather than free rate-scaling.
#[derive(Reflect, Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DomainRegime {
    /// State is a pure function of time — rate-scale freely (baked / `timeSamples`).
    #[default]
    Kinematic,
    /// Integrates — independent rate is bounded by solver stability / co-sim.
    Causal,
}

/// A clock node: an affine child of `parent` (or the world clock when `parent` is
/// `None`). `local_t = offset + scale·parent_t`. A domain entity always carries
/// this; adding [`Playback`] makes it a *driven* domain.
#[derive(Component, Reflect, Debug, Clone, Copy)]
#[reflect(Component)]
pub struct TimeDomain {
    /// Parent domain entity; `None` = child of the world clock.
    pub parent: Option<Entity>,
    /// Affine offset over the parent (seconds).
    pub offset: f64,
    /// Affine scale over the parent (rate multiplier; `100` means 100×).
    pub scale: f64,
    /// The map this one replaced, for parent times before the rate change.
    pub earlier: Option<EarlierMap>,
    /// Coupling class.
    pub regime: DomainRegime,
}

/// The affine map a rate change replaced. A window draws between the last two
/// ticks, so just after a change it still samples times from before it.
#[derive(Reflect, Debug, Clone, Copy, PartialEq)]
pub struct EarlierMap {
    /// Parent time of the rate change; this map holds before it.
    pub until: f64,
    /// Affine offset over the parent (seconds).
    pub offset: f64,
    /// Affine scale over the parent.
    pub scale: f64,
}

impl Default for TimeDomain {
    fn default() -> Self {
        Self {
            parent: None,
            offset: 0.0,
            scale: 1.0,
            earlier: None,
            regime: DomainRegime::Kinematic,
        }
    }
}

impl TimeDomain {
    /// A derived domain: `local_t = offset + scale·parent_t`.
    pub fn derived(parent: Option<Entity>, offset: f64, scale: f64) -> Self {
        Self {
            parent,
            offset,
            scale,
            earlier: None,
            regime: DomainRegime::Kinematic,
        }
    }

    /// Local time at `parent_t`, on the map that holds there.
    #[inline]
    pub fn local_t(&self, parent_t: f64) -> f64 {
        match self.earlier {
            Some(map) if parent_t < map.until => derived_local_t(map.offset, map.scale, parent_t),
            _ => derived_local_t(self.offset, self.scale, parent_t),
        }
    }

    /// Change the rate at `parent_t` without a jump in local time.
    fn change_rate(&mut self, scale: f64, parent_t: f64) {
        let local_t = self.local_t(parent_t);
        // A second change at the same moment replaces a map that never held.
        if self.earlier.is_none_or(|map| map.until < parent_t) {
            self.earlier = Some(EarlierMap {
                until: parent_t,
                offset: self.offset,
                scale: self.scale,
            });
        }
        self.scale = scale;
        self.offset = local_t - scale * parent_t;
    }
}

/// A driven domain's independent playhead. Present ⇒ the domain's resolved time is
/// `head` (authoritative), advanced by the world delta when `Playing`, optionally
/// clamped/looped to `[start, end]`.
#[derive(Component, Reflect, Debug, Clone, Copy)]
#[reflect(Component)]
pub struct Playback {
    /// Current local time (the playhead).
    pub head: f64,
    /// Play / pause.
    pub mode: TransportMode,
    /// Playback rate relative to the world delta (1.0 = realtime, 2.0 = double).
    pub rate: f64,
    /// Range start (seconds). If `end <= start` the range is unbounded.
    pub start: f64,
    /// Range end (seconds). If `end <= start` the range is unbounded.
    pub end: f64,
    /// Wrap to `start` at `end` (loop) vs clamp at `end` (one-shot).
    pub looping: bool,
}

impl Default for Playback {
    fn default() -> Self {
        Self {
            head: 0.0,
            mode: TransportMode::Playing,
            rate: 1.0,
            start: 0.0,
            end: 0.0,
            looping: false,
        }
    }
}

impl Playback {
    /// A replay playhead over `[start, end]` at `rate`, starting at `start`.
    pub fn replay(start: f64, end: f64, rate: f64, looping: bool) -> Self {
        Self {
            head: start,
            mode: TransportMode::Playing,
            rate,
            start,
            end,
            looping,
        }
    }

    /// Whether the range `[start, end]` is bounded (clamp/loop applies).
    #[inline]
    pub fn bounded(&self) -> bool {
        self.end > self.start
    }
}

/// Binds an entity to a [`TimeDomain`]. Absent ⇒ the world domain
/// ([`WorldTime::sim_secs`](crate::WorldTime)). "New domain from selection" =
/// spawn a domain entity and add this to each selected entity.
#[derive(Component, Reflect, Debug, Clone, Copy)]
#[reflect(Component)]
pub struct TimeBinding {
    /// The domain entity whose resolved local time drives this entity.
    pub domain: Entity,
}

/// What a **root** clock reads its time from. Root nodes are the only place raw
/// time enters the tree; every other node is an affine child of one of them.
///
/// The roots are not interchangeable, and the difference is the whole point:
///
/// * [`Tick`](ClockRoot::Tick) — the deterministic master. `t = WorldTime.sim_secs`,
///   derived from the integer [`SimTick`](lunco_core_runtime::SimTick) and gated by
///   [`TimeTransport`](crate::TimeTransport). Replicated, seekable, replayable.
///   **Freezes on pause** — and so does everything hanging under it.
/// * [`Wall`](ClockRoot::Wall) — `t = Time<Real>`. Free-running, never pauses,
///   non-deterministic by construction. It is for interaction such as camera and
///   UI easing. Scene state remains on the tick root.
#[derive(Component, Reflect, Debug, Clone, Copy, PartialEq, Eq)]
#[reflect(Component)]
pub enum ClockRoot {
    /// Deterministic tick master (`WorldTime.sim_secs`). Freezes on pause.
    Tick,
    /// Wall clock (`Time<Real>`). Never freezes.
    Wall,
}

/// One clock's resolved sample for this frame.
///
/// `dt` is what makes a clock *usable by a movement system*: without it, anything
/// that integrates (avatar fly, camera smoothing) has to reach past the clock tree
/// for a raw `Time<Real>`/`Time<Virtual>` delta — which is exactly why `lunco-avatar`
/// bypassed the domains entirely before this existed.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ClockSample {
    /// Resolved local time (seconds).
    pub t: f64,
    /// Local time advanced this frame (`t - t_prev`). Zero on a frozen clock, and
    /// on the first frame a clock is seen.
    pub dt: f64,
}

/// The well-known clocks, spawned once at startup. Handles, not state — the state
/// lives on the entities as [`TimeDomain`] / [`Playback`] / [`ClockRoot`].
///
/// The standing clock roots (doc 19 §11b):
///
/// ```text
///   real ── ClockRoot::Wall                sim ── ClockRoot::Tick
///    └── interaction                        ├── celestial (scaled child)
///                                           └── <animation / per-object domains>
/// ```
#[derive(Resource, Debug, Clone, Copy)]
pub struct Clocks {
    /// Wall root. Never pauses.
    pub real: Entity,
    /// Tick root — the deterministic sim master. Pausing this freezes its subtree.
    pub sim: Entity,
    /// Wall-rooted interaction clock: avatar, camera smoothing, UI easing. Keeps
    /// running while the sim is paused (that is its entire reason to exist).
    pub interaction: Entity,
    /// Celestial clock. It is always a scaled child of the deterministic sim root.
    pub celestial: Entity,
}

/// Read the celestial affine domain at an authoritative physics tick.
/// This is a projection of the existing clock tree, not an accumulated clock.
/// Fixed-cycle providers cannot use the per-frame ResolvedDomains snapshot:
/// several admitted ticks may execute before that snapshot is refreshed.
#[derive(SystemParam)]
pub struct CelestialClock<'w, 's> {
    clocks: Option<Res<'w, Clocks>>,
    mission: Res<'w, crate::MissionClock>,
    timeline: Res<'w, lunco_core_runtime::SimulationTimeline>,
    domains: Query<
        'w,
        's,
        (
            &'static TimeDomain,
            Option<&'static ClockRoot>,
            Option<&'static Playback>,
        ),
    >,
}

impl CelestialClock<'_, '_> {
    pub fn epoch_at_tick(&self, tick: lunco_core_runtime::SimTick) -> Result<f64, &'static str> {
        let local_s = self.mission_seconds_at_tick(tick)?;
        let epoch = self.mission.mission_epoch0_jd + local_s / crate::SECS_PER_DAY;
        if !epoch.is_finite() || epoch == 0.0 {
            return Err("celestial epoch is outside the finite range");
        }
        Ok(epoch)
    }

    /// Celestial time at `tick` in seconds since J2000 (TDB). A Julian date
    /// resolves about 40 µs, or 0.3 m of low orbit; this resolves below 1 µs.
    pub fn j2000_seconds_at_tick(
        &self,
        tick: lunco_core_runtime::SimTick,
    ) -> Result<f64, &'static str> {
        let local_s = self.mission_seconds_at_tick(tick)?;
        let seconds =
            (self.mission.mission_epoch0_jd - crate::J2000_JD) * crate::SECS_PER_DAY + local_s;
        seconds
            .is_finite()
            .then_some(seconds)
            .ok_or("celestial epoch is outside the finite range")
    }

    /// Celestial seconds that pass per simulation second.
    pub fn rate(&self) -> Result<f64, &'static str> {
        let (root, domain) = self.mapping()?;
        Ok(root.scale * domain.scale)
    }

    /// Celestial seconds since the mission epoch at `tick`.
    fn mission_seconds_at_tick(
        &self,
        tick: lunco_core_runtime::SimTick,
    ) -> Result<f64, &'static str> {
        let (root, domain) = self.mapping()?;
        let parent_s = derived_local_t(
            root.offset,
            root.scale,
            self.mission.sim_secs(tick.0, &self.timeline),
        );
        let local_s = domain.local_t(parent_s);
        if !parent_s.is_finite() || !local_s.is_finite() {
            return Err("celestial epoch is outside the finite range");
        }
        Ok(local_s)
    }

    /// The validated simulation root and its celestial child.
    fn mapping(&self) -> Result<(&TimeDomain, &TimeDomain), &'static str> {
        let clocks = self
            .clocks
            .as_deref()
            .ok_or("celestial clock handles are unavailable")?;
        let (root, root_kind, root_playback) = self
            .domains
            .get(clocks.sim)
            .map_err(|_| "simulation clock domain is unavailable")?;
        let (domain, domain_root, playback) = self
            .domains
            .get(clocks.celestial)
            .map_err(|_| "celestial clock domain is unavailable")?;
        if !matches!(root_kind, Some(ClockRoot::Tick))
            || root_playback.is_some()
            || domain.parent != Some(clocks.sim)
            || domain_root.is_some()
            || playback.is_some()
        {
            return Err("celestial clock must be an affine child of the simulation tick root");
        }
        if !root.offset.is_finite()
            || !root.scale.is_finite()
            || !domain.offset.is_finite()
            || !domain.scale.is_finite()
            || domain.scale.abs() > crate::MAX_CELESTIAL_TIME_RATE
        {
            return Err("celestial clock mapping is invalid");
        }
        Ok((root, domain))
    }
}

/// A [`SystemParam`](bevy::ecs::system::SystemParam) for "seconds of *interaction*
/// time that passed this frame".
///
/// This is the clock the avatar, the cameras and UI easing run on: wall-rooted, so
/// it **keeps advancing while the simulation is paused**. Systems used to reach for
/// a raw `Res<Time<Real>>` to get that behaviour, which worked but put the camera
/// outside the clock system entirely — it could not be inspected, rate-scaled, or
/// slowed for a cinematic. Read it through here instead.
#[derive(bevy::ecs::system::SystemParam)]
pub struct InteractionTime<'w> {
    clocks: Res<'w, Clocks>,
    resolved: Res<'w, ResolvedDomains>,
}

impl InteractionTime<'_> {
    /// Seconds the interaction clock advanced this frame.
    #[inline]
    pub fn delta_secs(&self) -> f32 {
        self.delta_secs_f64() as f32
    }

    /// Seconds the interaction clock advanced this frame, double precision (the
    /// avatar integrates its position in `f64` — big_space grid coordinates).
    #[inline]
    pub fn delta_secs_f64(&self) -> f64 {
        self.resolved.delta(self.clocks.interaction)
    }

    /// The interaction clock's local time, seconds.
    #[inline]
    pub fn elapsed_secs(&self) -> f64 {
        self.resolved.get(self.clocks.interaction).unwrap_or(0.0)
    }
}

/// Per-frame resolved sample for every clock entity. The animation sampler reads
/// this (via [`domain_time`]) rather than re-resolving the chain itself.
#[derive(Resource, Default, Debug)]
pub struct ResolvedDomains(pub HashMap<Entity, ClockSample>);

impl ResolvedDomains {
    /// Resolved local time for `domain`, or `None` if unknown this frame.
    #[inline]
    pub fn get(&self, domain: Entity) -> Option<f64> {
        self.0.get(&domain).map(|s| s.t)
    }

    /// Full sample (`t` **and** `dt`) for `domain`, or `None` if unknown this frame.
    #[inline]
    pub fn sample(&self, domain: Entity) -> Option<ClockSample> {
        self.0.get(&domain).copied()
    }

    /// Local seconds advanced by `domain` this frame — `0.0` if the clock is frozen
    /// or unknown. The entry point for any system that integrates on a clock.
    #[inline]
    pub fn delta(&self, domain: Entity) -> f64 {
        self.0.get(&domain).map(|s| s.dt).unwrap_or(0.0)
    }
}

/// Previous frame's resolved `t` per clock — the source of each clock's `dt`, and
/// of the *parent* delta that advances a driven playhead.
/// Previous frame's resolved times. Public because it appears in the (public)
/// [`advance_and_resolve_domains`] system signature; it is spine bookkeeping, not an
/// API — read [`ResolvedDomains`] instead.
#[derive(Resource, Default)]
pub struct LastClockT {
    /// Previous frame's resolved `t` per clock.
    per_clock: HashMap<Entity, f64>,
    /// Previous frame's root times — the parent delta for a clock with no parent
    /// entity, and the reason an unrooted driven head still advances.
    roots: RootTimes,
}

/// Marks a World that only draws the simulation. Its clock tree, and the
/// [`CelestialTime`] in it, resolves from the moment the World draws between
/// two ticks ([`SimulationPresentationTime`]) instead of the last whole tick,
/// so orbits and planets move with the bodies eased between those ticks. At a
/// high celestial rate one tick is a visible part of an orbit. A tick the World
/// presents does not publish its own moment ([`StepTimeSet`]): the planets are
/// placed by then, and a camera would take its level from another one.
#[derive(Resource, Clone, Copy, Debug, Default)]
pub struct ResolveDrawnTime;

/// System set wrapping [`advance_and_resolve_domains`] so cross-crate consumers
/// (the USD sampler in `lunco-usd-bevy-animation`) order their reads `.after` it.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DomainResolveSet;

/// System set in `FixedUpdate` that publishes the start of the running step as
/// [`WorldTime`] and [`CelestialTime`], before anything in the step reads them.
/// A World that only draws ([`ResolveDrawnTime`]) keeps the moment it draws.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct StepTimeSet;

/// System set that publishes [`CelestialTime`] after the domain tree resolves.
#[derive(SystemSet, Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CelestialTimeSet;

// --- pure resolution math (headless-testable) --------------------------------

/// Derived-domain affine map: `offset + scale·parent_t`.
#[inline]
pub fn derived_local_t(offset: f64, scale: f64, parent_t: f64) -> f64 {
    offset + scale * parent_t
}

/// Advance a driven playhead by `world_delta` and apply the range policy. Pure —
/// returns the new head, does not mutate.
pub fn step_playhead(pb: &Playback, world_delta: f64) -> f64 {
    if !matches!(pb.mode, TransportMode::Playing) {
        return pb.head;
    }
    let mut h = pb.head + world_delta * pb.rate;
    if pb.bounded() {
        let span = pb.end - pb.start;
        if pb.looping {
            // Wrap into [start, end) — rem_euclid handles negative rates too.
            h = pb.start + (h - pb.start).rem_euclid(span);
        } else {
            h = h.clamp(pb.start, pb.end);
        }
    }
    h
}

/// One clock's component data, snapshotted for pure resolution.
#[derive(Debug, Clone, Copy)]
pub struct DomainSnapshot {
    /// Parent (`None` = the `sim` root) and the affine maps over it.
    pub domain: TimeDomain,
    /// Playback, if this is a *driven* clock (own seekable head).
    pub playback: Option<Playback>,
    /// Root source, if this is a *root* clock. Roots ignore `parent`.
    pub root: Option<ClockRoot>,
}

/// The raw time entering the tree at the roots this frame.
#[derive(Debug, Clone, Copy, Default)]
pub struct RootTimes {
    /// `WorldTime.sim_secs` — the deterministic tick master. Frozen on pause.
    pub sim_secs: f64,
    /// `Time<Real>` elapsed seconds. Never frozen.
    pub wall_secs: f64,
}

/// Resolve every clock in one memoized walk, stepping driven playheads by their
/// **parent's** delta as it goes.
///
/// Three node kinds, in precedence order:
/// 1. **Root** — `t = offset + scale · (sim_secs | wall_secs)`. The only entry point
///    for raw time.
/// 2. **Driven** (has [`Playback`]) — `t = head`, where the head advanced by the
///    *parent's* delta this frame. A frozen parent hands it `dt = 0`, so the head
///    holds: pause propagates into driven clocks too, without a flag.
/// 3. **Derived** — `t = offset + scale · parent_t`. A frozen parent freezes it
///    structurally, because `parent_t` simply stops changing.
///
/// `last` is the previous frame's resolved `t` per clock, which is what makes the
/// parent delta available without a second pass. Depth-capped against cycles;
/// unknown/missing parents fall back to the sim root.
pub fn resolve_clocks(
    snap: &HashMap<Entity, DomainSnapshot>,
    last: &HashMap<Entity, f64>,
    roots: RootTimes,
    last_roots: RootTimes,
    sim_root: Option<Entity>,
) -> HashMap<Entity, ClockSample> {
    let mut out: HashMap<Entity, ClockSample> = HashMap::new();
    for &e in snap.keys() {
        resolve_one(snap, last, roots, last_roots, sim_root, e, 0, &mut out);
    }
    out
}

/// The memoized recursion behind [`resolve_clocks`]. Returns the clock's `t`.
#[allow(clippy::too_many_arguments)]
fn resolve_one(
    snap: &HashMap<Entity, DomainSnapshot>,
    last: &HashMap<Entity, f64>,
    roots: RootTimes,
    last_roots: RootTimes,
    sim_root: Option<Entity>,
    domain: Entity,
    depth: u32,
    out: &mut HashMap<Entity, ClockSample>,
) -> f64 {
    if let Some(s) = out.get(&domain) {
        return s.t;
    }
    // Cycle / depth guard: fall back to the deterministic master rather than spin.
    if depth > 16 {
        return roots.sim_secs;
    }
    let Some(s) = snap.get(&domain) else {
        return roots.sim_secs;
    };

    let t = if let Some(root) = s.root {
        let src = match root {
            ClockRoot::Tick => roots.sim_secs,
            ClockRoot::Wall => roots.wall_secs,
        };
        s.domain.local_t(src)
    } else {
        // Parent defaults to the sim root.
        let parent = s.domain.parent.or(sim_root);
        let parent_t = match parent {
            Some(p) => resolve_one(snap, last, roots, last_roots, sim_root, p, depth + 1, out),
            None => roots.sim_secs,
        };
        match s.playback {
            Some(pb) => {
                // Driven: advance the head by the PARENT's delta. A frozen parent
                // yields 0 → the head holds. This is how a pause reaches a driven
                // clock without anyone propagating a flag.
                //
                // With no parent ENTITY to look up (an unrooted domain), fall back to
                // the previous frame's sim root time — otherwise the delta would be a
                // constant 0 and the head would never advance at all.
                let parent_last = match parent {
                    Some(p) => last.get(&p).copied().unwrap_or(parent_t),
                    None => last_roots.sim_secs,
                };
                step_playhead(&pb, parent_t - parent_last)
            }
            None => s.domain.local_t(parent_t),
        }
    };

    let dt = t - last.get(&domain).copied().unwrap_or(t);
    out.insert(domain, ClockSample { t, dt });
    t
}

/// Resolve an entity's clock from the per-frame [`ResolvedDomains`]. An unbound
/// entity uses the world clock; an explicit binding whose domain is unavailable
/// returns `None` so its owner can report and hold the affected operation.
#[inline]
pub fn domain_time(
    resolved: &ResolvedDomains,
    binding: Option<&TimeBinding>,
    world: &WorldTime,
) -> Option<f64> {
    match binding {
        Some(binding) => resolved.get(binding.domain),
        None => Some(world.sim_secs),
    }
}

// --- the Bevy system ---------------------------------------------------------

/// Resolve the whole clock tree once per frame into [`ResolvedDomains`].
///
/// Snapshot → pure resolve → write back. The snapshot is what lets the pure
/// resolver step driven heads mid-walk without a mutable/immutable `Playback`
/// aliasing conflict.
///
/// Runs in `PreUpdate` from the `WorldTime` published after the preceding fixed
/// loop. Nothing downstream recomputes a clock; it only reads the resolved
/// sample.
pub fn advance_and_resolve_domains(
    world: Res<WorldTime>,
    drawn: Option<Res<SimulationPresentationTime>>,
    draws: Option<Res<ResolveDrawnTime>>,
    real: Res<Time<bevy::time::Real>>,
    clocks: Option<Res<Clocks>>,
    mut last: ResMut<LastClockT>,
    mut q: Query<(
        Entity,
        &TimeDomain,
        Option<&mut Playback>,
        Option<&ClockRoot>,
    )>,
    mut resolved: ResMut<ResolvedDomains>,
) {
    let roots = RootTimes {
        sim_secs: drawn
            .filter(|_| draws.is_some())
            .map_or(world.sim_secs, |drawn| drawn.sim_secs),
        wall_secs: real.elapsed_secs_f64(),
    };
    let sim_root = clocks.map(|c| c.sim);

    let mut snap: HashMap<Entity, DomainSnapshot> = HashMap::new();
    for (e, d, pb, root) in &q {
        snap.insert(
            e,
            DomainSnapshot {
                domain: *d,
                playback: pb.copied(),
                root: root.copied(),
            },
        );
    }

    let samples = resolve_clocks(&snap, &last.per_clock, roots, last.roots, sim_root);

    // Write the advanced heads back onto the driven clocks — the `Playback` component
    // stays the authority for the head, so a seek/pause lands on it directly.
    for (e, _, pb, _) in &mut q {
        if let Some(mut pb) = pb {
            if let Some(s) = samples.get(&e) {
                if pb.head != s.t {
                    pb.head = s.t;
                }
            }
        }
    }

    last.per_clock.clear();
    last.per_clock
        .extend(samples.iter().map(|(&e, s)| (e, s.t)));
    last.roots = roots;
    resolved.0 = samples;
}

/// Publish the celestial calendar sample from its resolved world-time child.
/// Rendering consumes this frame snapshot. Physical providers evaluate the
/// same domain at their communication boundary through `CelestialClock`.
pub fn write_celestial_time(
    clocks: Option<Res<Clocks>>,
    resolved: Res<ResolvedDomains>,
    mission: Res<crate::MissionClock>,
    mut celestial_time: ResMut<CelestialTime>,
) {
    let Some(clocks) = clocks else { return };
    let Some(sample) = resolved.sample(clocks.celestial) else {
        return;
    };
    celestial_time.delta_secs = sample.dt;
    celestial_time.epoch_jd = mission.mission_epoch0_jd + sample.t / crate::SECS_PER_DAY;
}

/// Publish [`WorldTime`] and [`CelestialTime`] at the start of the step being
/// run, the boundary the last step ended on. One update runs several steps when
/// the computer or a model falls behind; each of them must read its own moment,
/// or the results would depend on how the steps were spread over updates.
pub(crate) fn publish_step_time(
    tick: Res<lunco_core_runtime::SimTick>,
    timeline: Res<lunco_core_runtime::SimulationTimeline>,
    mission: Res<crate::MissionClock>,
    clock: CelestialClock,
    mut world_time: ResMut<WorldTime>,
    mut celestial_time: ResMut<CelestialTime>,
) {
    let start = lunco_core_runtime::SimTick(tick.0.saturating_sub(1));
    *world_time = WorldTime::at_tick(start, &mission, &timeline);
    // An invalid clock mapping is reported by the providers that sample it.
    let before = lunco_core_runtime::SimTick(start.0.saturating_sub(1));
    if let (Ok(epoch_jd), Ok(now_s), Ok(before_s)) = (
        clock.epoch_at_tick(start),
        clock.mission_seconds_at_tick(start),
        clock.mission_seconds_at_tick(before),
    ) {
        *celestial_time = CelestialTime {
            epoch_jd,
            delta_secs: now_s - before_s,
        };
    }
}

/// Startup: spawn the well-known roots, celestial child, and publish [`Clocks`].
fn spawn_well_known_clocks(mut commands: Commands) {
    let real = commands
        .spawn((
            Name::new("Clock:Real"),
            TimeDomain::default(),
            ClockRoot::Wall,
        ))
        .id();
    let sim = commands
        .spawn((
            Name::new("Clock:Sim"),
            TimeDomain::default(),
            ClockRoot::Tick,
        ))
        .id();
    // Wall-rooted: the avatar and the camera keep moving while the sim is paused.
    let interaction = commands
        .spawn((
            Name::new("Clock:Interaction"),
            TimeDomain::derived(Some(real), 0.0, 1.0),
        ))
        .id();
    let celestial = commands
        .spawn((
            Name::new("Clock:Celestial"),
            TimeDomain::derived(Some(sim), 0.0, 1.0),
        ))
        .id();
    commands.insert_resource(Clocks {
        real,
        sim,
        interaction,
        celestial,
    });
}

/// Spawn a **derived** domain entity (`local_t = offset + scale·parent_t`).
pub fn spawn_derived_domain(
    commands: &mut Commands,
    parent: Option<Entity>,
    offset: f64,
    scale: f64,
) -> Entity {
    commands
        .spawn((
            TimeDomain::derived(parent, offset, scale),
            Name::new("DerivedTimeDomain"),
        ))
        .id()
}

/// Spawn a **driven** domain entity (own playhead). `parent` feeds the affine
/// chain for any *derived* children; the driven head itself advances on the world
/// delta (v1).
pub fn spawn_driven_domain(
    commands: &mut Commands,
    parent: Option<Entity>,
    playback: Playback,
) -> Entity {
    commands
        .spawn((
            TimeDomain::derived(parent, 0.0, 1.0),
            playback,
            Name::new("DrivenTimeDomain"),
        ))
        .id()
}

// --- animation preview transport (doc 19 — T7) -------------------------------

/// The singleton **animation preview** domain for entities explicitly bound
/// by an editor or cinematic workflow. Scene-authored animation without a
/// [`TimeBinding`] follows [`crate::SimulationPresentationTime`]. This domain's
/// [`Playback`] head can be paused, seeked, or rate-scaled without touching the
/// physics clock, which is gated by [`TimeTransport`](crate::TimeTransport).
/// The [`ControlAnimation`] command and Inspector transport widget drive it.
#[derive(Resource, Debug, Clone, Copy)]
pub struct AnimationPreview {
    /// The driven domain entity (carries the [`Playback`] head).
    pub domain: Entity,
}

/// Startup: spawn the singleton [`AnimationPreview`] domain (rate 1, playing,
/// unbounded). Idempotent-by-construction — guarded `TimePlugin` adds run once.
fn spawn_animation_preview(mut commands: Commands) {
    let domain = commands
        .spawn((
            Name::new("AnimationPreview"),
            TimeDomain::default(),
            Playback::default(),
        ))
        .id();
    commands.insert_resource(AnimationPreview { domain });
}

/// Drive the [`AnimationPreview`] transport. Each field is optional so one verb
/// covers run / pause / scroll(seek) / rate / loop — `{"type":"ExecuteCommand","command":"ControlAnimation",
/// "params":{"playing":false}}` pauses, `{"seek_secs":3.0}` scrubs to 3 s,
/// `{"rate":2.0}` doubles speed, `{"looping":true}` loops. Headless-safe: it only
/// writes the preview domain's [`Playback`], never any UI or render resource.
///
/// Fields are orthogonal, so a **restart** is one trigger:
/// `{"playing":true,"seek_secs":0.0}` — seek to the range start and run. Seek to
/// [`Playback::start`] rather than a literal `0.0`: [`step_playhead`] clamps to
/// `[start, end]`, so on a clip whose range starts late a hardcoded 0 lands
/// outside the range and snaps forward on the next step.
#[Command(default, simulation)]
pub struct ControlAnimation {
    /// Which driven domain to control. `None` = the shared [`AnimationPreview`].
    ///
    /// A per-object driven clock (a camera path's, say) is otherwise unreachable:
    /// it owns its own [`Playback`], so the preview transport does not touch it and
    /// the shot cannot be paused, scrubbed or replayed at all. Point this at the
    /// domain entity to drive it with the same one verb.
    pub target: Option<Entity>,
    /// Play (`Some(true)`) / pause (`Some(false)`) the animation; `None` leaves it.
    pub playing: Option<bool>,
    /// Seek the playhead to this time in **seconds**; `None` leaves it.
    pub seek_secs: Option<f64>,
    /// Playback rate (1.0 = realtime); `None` leaves it.
    pub rate: Option<f64>,
    /// Wrap at the range end instead of clamping (`None` leaves it). Honoured by
    /// [`step_playhead`], and only meaningful once the range is bounded — an
    /// unbounded `Playback` ignores it, so a looping camera path needs an authored
    /// clip span from its camera-track binding.
    pub looping: Option<bool>,
}

#[on_command(ControlAnimation)]
fn on_control_animation(
    trigger: On<ControlAnimation>,
    preview: Option<Res<AnimationPreview>>,
    mut q: Query<&mut Playback>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let cmd = trigger.event();
    // An explicit target drives that per-object domain; otherwise the shared
    // preview. Same verb either way.
    let Some(domain) = cmd.target.or_else(|| preview.map(|p| p.domain)) else {
        let detail = "animation preview is unavailable".to_owned();
        warn!("[time] rejected ControlAnimation: {detail}");
        lunco_core::trigger_runtime_error(
            &mut commands,
            "animation-command-rejected",
            detail.clone(),
        );
        return Err(detail);
    };
    let Ok(mut pb) = q.get_mut(domain) else {
        let detail = format!("animation target {domain:?} has no live Playback owner");
        warn!("[time] rejected ControlAnimation: {detail}");
        lunco_core::trigger_runtime_error(
            &mut commands,
            "animation-command-rejected",
            detail.clone(),
        );
        return Err(detail);
    };
    apply_control_animation(&mut pb, cmd).map_err(|detail| {
        warn!("[time] rejected ControlAnimation: {detail}");
        lunco_core::trigger_runtime_error(
            &mut commands,
            "animation-command-rejected",
            detail.clone(),
        );
        detail
    })?;
    Ok(Ack::default())
}

/// Pure transport edit — apply a [`ControlAnimation`] to a [`Playback`]. Split
/// out so the verb is unit-tested headless without an observer / world.
pub fn apply_control_animation(pb: &mut Playback, cmd: &ControlAnimation) -> Result<(), String> {
    if cmd.seek_secs.is_some_and(|value| !value.is_finite())
        || cmd.rate.is_some_and(|value| !value.is_finite())
    {
        return Err("animation seek and rate must be finite".to_owned());
    }
    if let Some(playing) = cmd.playing {
        pb.mode = if playing {
            TransportMode::Playing
        } else {
            TransportMode::Paused
        };
    }
    if let Some(secs) = cmd.seek_secs {
        pb.head = secs;
    }
    if let Some(rate) = cmd.rate {
        pb.rate = rate;
    }
    if let Some(looping) = cmd.looping {
        pb.looping = looping;
    }
    Ok(())
}

/// Select how the host advances the application loop, independently of the
/// transport rate controlled by [`SetTimeTransport`]. `Realtime` keeps
/// the normal wall-clock cadence; `MaxSpeed` lets headless, recording, and test
/// hosts run the fixed lattice without an intentional wall-clock wait.
#[Command(default, simulation)]
pub struct SetSimulationExecutionMode {
    /// Host execution policy.
    pub mode: lunco_core_runtime::SimulationExecutionMode,
}

#[on_command(SetSimulationExecutionMode)]
fn on_set_simulation_execution_mode(
    trigger: On<SetSimulationExecutionMode>,
    mut mode: ResMut<lunco_core_runtime::SimulationExecutionMode>,
) {
    let requested = trigger.event().mode;
    if *mode != requested {
        bevy::log::info!(
            "[pacing] execution mode changed: {:?} -> {:?}",
            *mode,
            requested
        );
        *mode = requested;
    }
}

/// Change the simulation rate: the number of fixed ticks per simulated
/// second. The change applies from the next tick boundary; simulated time stays
/// continuous and only later ticks use the new step. A rate outside
/// `MIN_SIMULATION_HZ..=MAX_SIMULATION_HZ`, or any change while an owner such as
/// networking holds the rate, is rejected. Each scene starts at
/// `DEFAULT_SIMULATION_HZ`. Distinct from [`SetTimeTransport`], which scales
/// simulated time against the wall clock.
#[Command(default, simulation)]
pub struct SetSimulationRate {
    /// Fixed ticks per simulated second.
    pub hz: f64,
}

#[on_command(SetSimulationRate)]
fn on_set_simulation_rate(
    trigger: On<SetSimulationRate>,
    tick: Res<lunco_core_runtime::SimTick>,
    mut timeline: ResMut<lunco_core_runtime::SimulationTimeline>,
    mut fixed: ResMut<Time<Fixed>>,
) -> Result<Ack, String> {
    let before = timeline.hz();
    let hz = trigger.event().hz;
    lunco_core_runtime::set_simulation_rate(&mut timeline, &mut fixed, *tick, hz).map_err(
        |detail| {
            warn!("[time] rejected SetSimulationRate: {detail}");
            detail
        },
    )?;
    if before.to_bits() != hz.to_bits() {
        info!(
            "[time] simulation rate changed at tick {}: {before} Hz -> {hz} Hz",
            tick.0
        );
    }
    Ok(Ack::default())
}

/// Drive the LIVE-WORLD transport (physics/tick clock), distinct from
/// [`ControlAnimation`] which drives the keyframe preview. Each field optional so
/// one verb covers pause / play / rate — `{"type":"ExecuteCommand","command":"SetTimeTransport",
/// "params":{"playing":false}}` PAUSES the whole simulation (tick + physics),
/// `{"rate":4.0}` runs it 4× realtime, and the bounded causal ladder ends at
/// 64×. Rates below 0.1× or above 64× are rejected. CelestialTime has one scaled
/// child clock; changing its rate never changes this causal transport.
/// This is THE pause command:
/// exposed on the API/MCP and wrapped by the rhai prelude verbs
/// `pause()`/`play()`/`set_rate()`, so a cutscene or a "reload-then-pause"
/// one-liner can freeze the world.
///
/// In a process that follows a session host ([`TransportAuthority`]) the command
/// is a request: it is validated here, the session layer carries it to the host,
/// and the transport changes when the host reports its decision.
#[Command(default, simulation)]
pub struct SetTimeTransport {
    /// Play (`Some(true)`) / pause (`Some(false)`); `None` leaves it.
    #[serde(default)]
    #[reflect(default)]
    pub playing: Option<bool>,
    /// Speed multiplier vs realtime (1.0 = realtime, bounded to 0.1–64.0 for
    /// the causal live transport); `None` leaves it.
    #[serde(default)]
    #[reflect(default)]
    pub rate: Option<f64>,
}

#[on_command(SetTimeTransport)]
fn on_set_time_transport(
    trigger: On<SetTimeTransport>,
    mut transport: ResMut<crate::TimeTransport>,
    authority: Res<TransportAuthority>,
    mut pending_scene_pause: Option<ResMut<crate::PendingScenePause>>,
    coordinator: Option<Res<lunco_core::SceneTransitionCoordinator>>,
    lifecycle: Res<crate::lifecycle::SimulationLifecycle>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let before = *transport;
    let command = trigger.event();
    let mut requested = before;
    apply_time_transport(&mut requested, command).map_err(|detail| {
        warn!("[time] rejected SetTimeTransport: {detail}");
        detail
    })?;
    if authority.follows_host() {
        return Ok(Ack::default());
    }
    *transport = requested;
    crate::lifecycle::transport_changed(&lifecycle, before.mode, transport.mode, &mut commands);
    if command.playing == Some(false)
        && coordinator.is_some_and(|state| state.active().is_some() || state.has_admitted())
    {
        if let Some(pending_scene_pause) = pending_scene_pause.as_deref_mut() {
            pending_scene_pause.0 = true;
        }
    }
    if before.mode != transport.mode || before.rate.to_bits() != transport.rate.to_bits() {
        info!(
            "[time] transport changed: mode {:?} -> {:?}, rate {:.3} -> {:.3}",
            before.mode, transport.mode, before.rate, transport.rate
        );
    }
    Ok(Ack::default())
}

pub(crate) fn on_scene_transition_started(
    trigger: On<lunco_core::SceneTransitionStarted>,
    mut scene_time: Option<ResMut<crate::SceneTimeState>>,
) {
    let Some(state) = scene_time.as_deref_mut() else {
        return;
    };
    // A presentation World receives the simulation's state ahead of the events
    // of the same update. A load that settles within one update is then heard
    // to start after its time was installed, and must not close the gate again.
    if state.transition_id == Some(trigger.event().id) {
        return;
    }
    state.begin_scene_load(trigger.event().id);
}

pub(crate) fn on_scene_owner_retired(
    trigger: On<lunco_core::SceneOwnerRetired>,
    mut scene_time: Option<ResMut<crate::SceneTimeState>>,
    transport: Option<ResMut<crate::TimeTransport>>,
    pending_scene_pause: Option<ResMut<crate::PendingScenePause>>,
    rate: RetiredSceneRate,
) {
    let Some(state) = scene_time.as_deref_mut() else {
        return;
    };
    if state.transition_id != Some(trigger.event().id) {
        return;
    }
    state.clear_scene();
    pause_retired_scene(transport, pending_scene_pause);
    rate.reset();
}

/// The simulation rate belongs to the retiring scene; its replacement starts at
/// the default rate.
#[derive(SystemParam)]
pub(crate) struct RetiredSceneRate<'w> {
    tick: Option<Res<'w, lunco_core_runtime::SimTick>>,
    timeline: Option<ResMut<'w, lunco_core_runtime::SimulationTimeline>>,
    fixed: Option<ResMut<'w, Time<Fixed>>>,
}

impl RetiredSceneRate<'_> {
    fn reset(self) {
        let (Some(tick), Some(mut timeline), Some(mut fixed)) =
            (self.tick, self.timeline, self.fixed)
        else {
            return;
        };
        if timeline.hz().to_bits() == lunco_core_runtime::DEFAULT_SIMULATION_HZ.to_bits() {
            return;
        }
        if let Err(detail) = lunco_core_runtime::set_simulation_rate(
            &mut timeline,
            &mut fixed,
            *tick,
            lunco_core_runtime::DEFAULT_SIMULATION_HZ,
        ) {
            warn!("[time] retired scene kept its simulation rate: {detail}");
        }
    }
}

fn pause_retired_scene(
    mut transport: Option<ResMut<crate::TimeTransport>>,
    mut pending_scene_pause: Option<ResMut<crate::PendingScenePause>>,
) {
    if let Some(transport) = transport.as_deref_mut() {
        transport.mode = crate::TransportMode::Paused;
    }
    if let Some(pending_scene_pause) = pending_scene_pause.as_deref_mut() {
        pending_scene_pause.0 = false;
    }
}

pub(crate) fn on_scene_transition_failed(
    trigger: On<lunco_core::SceneTransitionFailed>,
    mut scene_time: Option<ResMut<crate::SceneTimeState>>,
    transport: Option<ResMut<crate::TimeTransport>>,
    pending_scene_pause: Option<ResMut<crate::PendingScenePause>>,
) {
    let Some(state) = scene_time.as_deref_mut() else {
        return;
    };
    if state.transition_id != Some(trigger.event().id) {
        return;
    }
    state.clear_scene();
    pause_retired_scene(transport, pending_scene_pause);
}

pub(crate) fn on_scene_transition_completed(
    trigger: On<lunco_core::SceneTransitionCompleted>,
    scene_time: Option<ResMut<crate::SceneTimeState>>,
    transport: Option<ResMut<crate::TimeTransport>>,
    pending_scene_pause: Option<ResMut<crate::PendingScenePause>>,
) {
    if trigger.event().transition != lunco_core::SceneTransition::Clear {
        return;
    }
    if let Some(mut state) = scene_time {
        if state.transition_id != Some(trigger.event().id) {
            return;
        }
        state.clear_scene();
    }
    pause_retired_scene(transport, pending_scene_pause);
}

/// Who decides this process's live transport.
///
/// The process decides its own by default. A session client follows its host:
/// the session layer installs [`Self::host`] on joining, replaces it with each
/// transport the host reports ([`Self::host_reported`]), and restores
/// [`Self::local`] on leaving.
#[derive(Resource, Debug, Clone, Copy, Default)]
pub struct TransportAuthority(TransportSource);

#[derive(Debug, Clone, Copy, Default)]
enum TransportSource {
    #[default]
    Local,
    /// The host's last reported transport; `None` until its first report.
    Host(Option<crate::TimeTransport>),
}

impl TransportAuthority {
    /// This process decides its own transport.
    pub fn local() -> Self {
        Self(TransportSource::Local)
    }

    /// A session host decides, and has not reported its transport yet.
    pub fn host() -> Self {
        Self(TransportSource::Host(None))
    }

    /// A session host decides and reports this transport. A rate outside the
    /// live transport's bounds is rejected.
    pub fn host_reported(playing: bool, rate: f64) -> Result<Self, String> {
        let transport = crate::TimeTransport {
            mode: if playing {
                crate::TransportMode::Playing
            } else {
                crate::TransportMode::Paused
            },
            rate,
        };
        transport.validate()?;
        Ok(Self(TransportSource::Host(Some(transport))))
    }

    /// Whether a session host decides this process's transport.
    pub fn follows_host(&self) -> bool {
        matches!(self.0, TransportSource::Host(_))
    }
}

/// Apply the session host's reported transport. A scene that is selecting its
/// epoch keeps the pause its own lifecycle holds; the report is applied when
/// that scene's time is installed.
pub(crate) fn follow_host_transport(
    authority: Res<TransportAuthority>,
    scene_time: Option<Res<crate::SceneTimeState>>,
    mut transport: ResMut<crate::TimeTransport>,
    lifecycle: Res<crate::lifecycle::SimulationLifecycle>,
    mut commands: Commands,
) {
    let TransportSource::Host(Some(host)) = authority.0 else {
        return;
    };
    if scene_time.is_some_and(|state| state.holds_simulation()) {
        return;
    }
    let before = *transport;
    if before.mode == host.mode && before.rate.to_bits() == host.rate.to_bits() {
        return;
    }
    *transport = host;
    crate::lifecycle::transport_changed(&lifecycle, before.mode, host.mode, &mut commands);
    info!(
        "[time] following host transport: mode {:?} -> {:?}, rate {:.3} -> {:.3}",
        before.mode, host.mode, before.rate, host.rate
    );
}

fn apply_time_transport(
    transport: &mut crate::TimeTransport,
    cmd: &SetTimeTransport,
) -> Result<(), String> {
    let mut next = *transport;
    if let Some(playing) = cmd.playing {
        next.mode = if playing {
            crate::TransportMode::Playing
        } else {
            crate::TransportMode::Paused
        };
    }
    if let Some(rate) = cmd.rate {
        next.rate = rate;
    }
    next.validate()?;
    *transport = next;
    Ok(())
}

/// Rate-scale or seek the celestial child of [`WorldTime`]. The command cannot
/// re-parent it to wall time or another domain.
#[Command(default, simulation)]
pub struct SetCelestialClock {
    /// Rate relative to the selected parent, bounded to ±100,000×.
    pub scale: Option<f64>,
    /// Affine offset in seconds. For celestial time, `epoch_jd` is the clearer seek API.
    pub offset: Option<f64>,
    /// Seek the celestial clock to an absolute date (Julian Date, TDB).
    pub epoch_jd: Option<f64>,
}

#[on_command(SetCelestialClock)]
fn on_set_celestial_clock(
    trigger: On<SetCelestialClock>,
    clocks: Option<Res<Clocks>>,
    mission: Res<crate::MissionClock>,
    tick: Res<lunco_core_runtime::SimTick>,
    timeline: Res<lunco_core_runtime::SimulationTimeline>,
    mut q: Query<&mut TimeDomain>,
) -> Result<Ack, String> {
    let Some(clocks) = clocks else {
        bevy::log::warn!("[time] rejected SetCelestialClock: well-known clocks are not ready");
        return Err("well-known clocks are not ready".to_string());
    };
    let cmd = trigger.event();
    if cmd
        .scale
        .is_some_and(|rate| !rate.is_finite() || rate.abs() > crate::MAX_CELESTIAL_TIME_RATE)
    {
        bevy::log::warn!(
            "[time] rejected celestial clock rate {:?}; supported magnitude is at most {}x",
            cmd.scale,
            crate::MAX_CELESTIAL_TIME_RATE
        );
        return Err(format!(
            "celestial clock rate must be finite and at most {}x in magnitude",
            crate::MAX_CELESTIAL_TIME_RATE
        ));
    }
    if cmd.offset.is_some_and(|offset| !offset.is_finite())
        || cmd.epoch_jd.is_some_and(|jd| !jd.is_finite() || jd == 0.0)
        || (cmd.offset.is_some() && cmd.epoch_jd.is_some())
    {
        bevy::log::warn!(
            "[time] rejected SetCelestialClock with a non-finite offset, invalid epoch, or conflicting seek fields"
        );
        return Err(
            "offset and epoch_jd must be finite, valid, and cannot both be supplied".to_string(),
        );
    }

    let Ok(mut next) = q.get(clocks.celestial).copied() else {
        bevy::log::warn!("[time] rejected SetCelestialClock: celestial domain is missing");
        return Err("celestial domain is missing".to_string());
    };
    if next.parent != Some(clocks.sim) {
        bevy::log::error!(
            "[time] celestial domain is not a child of WorldTime; refusing clock update"
        );
        return Err("celestial domain is not a child of WorldTime".to_string());
    }
    let Ok(root) = q.get(clocks.sim).copied() else {
        bevy::log::warn!("[time] rejected SetCelestialClock: WorldTime domain is missing");
        return Err("WorldTime domain is missing".to_string());
    };
    // Anchored at the tick reached. `ResolvedDomains` is refreshed once a frame,
    // so after several ticks in one frame it would turn the sky back.
    let source_t = derived_local_t(root.offset, root.scale, mission.sim_secs(tick.0, &timeline));
    let current_time = next.local_t(source_t);
    if !source_t.is_finite()
        || !current_time.is_finite()
        || !mission.mission_epoch0_jd.is_finite()
        || !next.offset.is_finite()
        || !next.scale.is_finite()
    {
        bevy::log::error!(
            "[time] rejected SetCelestialClock because its WorldTime parent sample is invalid"
        );
        return Err("WorldTime parent sample is invalid".to_string());
    }
    if let Some(scale) = cmd.scale {
        next.change_rate(scale, source_t);
    }
    if let Some(offset) = cmd.offset {
        next.offset = offset;
        next.earlier = None;
    }
    if let Some(epoch_jd) = cmd.epoch_jd {
        let desired_t = (epoch_jd - mission.mission_epoch0_jd) * crate::SECS_PER_DAY;
        if !desired_t.is_finite() {
            bevy::log::warn!(
                "[time] rejected SetCelestialClock because the requested epoch is outside the representable range"
            );
            return Err("requested epoch is outside the representable range".to_string());
        }
        next.offset = desired_t - next.scale * source_t;
        next.earlier = None;
    }
    let sample_t = next.offset + next.scale * source_t;
    let sample_epoch_jd = mission.mission_epoch0_jd + sample_t / crate::SECS_PER_DAY;
    if !next.offset.is_finite()
        || !next.scale.is_finite()
        || next.scale.abs() > crate::MAX_CELESTIAL_TIME_RATE
        || !sample_t.is_finite()
        || !sample_epoch_jd.is_finite()
        || sample_epoch_jd == 0.0
    {
        bevy::log::warn!(
            "[time] rejected SetCelestialClock because its resulting epoch is not finite"
        );
        return Err("resulting celestial epoch is outside the finite range".to_string());
    }
    *q.get_mut(clocks.celestial)
        .map_err(|_| "celestial domain is missing".to_string())? = next;
    Ok(Ack::new(OpId::new()))
}

/// Re-anchor the world clock at an absolute epoch (Julian Date, TDB) —
/// `{"type":"ExecuteCommand","command":"SetMissionEpoch","params":{"epoch_jd":2461253.0}}`. Sets both
/// the mission origin and the calendar anchor at the CURRENT tick, so the sim
/// jumps to that date without a tick discontinuity. Scene-time policy applies
/// its selected epoch through [`crate::ApplySceneTimeSelection`].
#[Command(default, simulation)]
pub struct SetMissionEpoch {
    /// Absolute epoch, Julian Date (TDB).
    pub epoch_jd: f64,
}

#[on_command(SetMissionEpoch)]
fn on_set_mission_epoch(
    trigger: On<SetMissionEpoch>,
    tick: Res<crate::SimTick>,
    mut clock: ResMut<crate::MissionClock>,
    clocks: Option<Res<Clocks>>,
    mut domains: Query<&mut TimeDomain>,
    mut commands: Commands,
) -> Result<Ack, String> {
    let jd = trigger.event().epoch_jd;
    if !jd.is_finite() || jd == 0.0 {
        let detail = format!("mission epoch must be finite and nonzero, received {jd:?}");
        bevy::log::warn!("[time] rejected SetMissionEpoch: {detail}");
        lunco_core::trigger_runtime_error(&mut commands, "mission-epoch-rejected", detail.clone());
        return Err(detail);
    }
    *clock = crate::MissionClock::anchored(jd, tick.0);
    if let Some(clocks) = clocks {
        if let Ok(mut domain) = domains.get_mut(clocks.celestial) {
            if domain.parent == Some(clocks.sim) {
                domain.offset = 0.0;
                domain.earlier = None;
            }
        }
    }
    bevy::log::info!("[time] mission epoch re-anchored to JD {jd:.4}");
    Ok(Ack::default())
}

#[derive(SystemParam)]
pub(crate) struct ApplySceneTimeSelectionParams<'w, 's> {
    scene_time: ResMut<'w, crate::SceneTimeState>,
    transport: ResMut<'w, crate::TimeTransport>,
    mission: ResMut<'w, crate::MissionClock>,
    tick: Res<'w, lunco_core_runtime::SimTick>,
    clocks: Option<Res<'w, Clocks>>,
    q_domain: Query<'w, 's, &'static mut TimeDomain>,
    q_playback: Query<'w, 's, &'static mut Playback>,
    preview: Option<Res<'w, AnimationPreview>>,
    pending_scene_pause: Option<ResMut<'w, crate::PendingScenePause>>,
    resolved: ResMut<'w, ResolvedDomains>,
    last: ResMut<'w, LastClockT>,
    faults: ResMut<'w, lunco_core::RuntimeFaults>,
    timeline: ResMut<'w, lunco_core_runtime::SimulationTimeline>,
    fixed: ResMut<'w, Time<Fixed>>,
    commands: Commands<'w, 's>,
}

pub(crate) fn on_apply_scene_time_selection(
    trigger: On<crate::ApplySceneTimeSelection>,
    params: ApplySceneTimeSelectionParams,
) {
    let ApplySceneTimeSelectionParams {
        mut scene_time,
        mut transport,
        mut mission,
        tick,
        clocks,
        mut q_domain,
        mut q_playback,
        preview,
        mut pending_scene_pause,
        mut resolved,
        mut last,
        mut faults,
        mut timeline,
        mut fixed,
        mut commands,
    } = params;
    let selection = &trigger.event().selection;
    if scene_time.transition_id != Some(selection.transition_id) {
        bevy::log::debug!(
            selected_transition = selection.transition_id.get(),
            active_transition = scene_time.transition_id.map(|id| id.get()),
            "[time] ignoring stale scene-time selection"
        );
        return;
    }
    if !selection.epoch_jd.is_finite()
        || selection.epoch_jd == 0.0
        || !matches!(selection.source, "authored" | "computer_time")
        || scene_time.phase != crate::SceneTimePhase::Loading
    {
        transport.mode = crate::TransportMode::Paused;
        let detail = format!(
            "scene time selection cannot be applied (source={}, epoch_jd={}, phase={:?})",
            selection.source, selection.epoch_jd, scene_time.phase
        );
        faults.raise(
            "scene-time-policy-invalid",
            None,
            "scene.time.select",
            detail.clone(),
        );
        bevy::log::error!("[time] {detail}");
        return;
    }

    // The scene's step rate starts at the tick that anchors its mission clock.
    if let Err(detail) = lunco_core_runtime::set_simulation_rate(
        &mut timeline,
        &mut fixed,
        *tick,
        f64::from(selection.steps_per_second),
    ) {
        transport.mode = crate::TransportMode::Paused;
        faults.raise(
            "simulation-rate-invalid",
            None,
            "scene.time.select",
            detail.clone(),
        );
        bevy::log::error!("[time] {detail}");
        return;
    }
    let epoch_jd = selection.epoch_jd;
    let source = selection.source;
    scene_time.begin_selection_application(selection);

    if let Some(clocks) = clocks {
        if let Ok(mut domain) = q_domain.get_mut(clocks.celestial) {
            *domain = TimeDomain::derived(Some(clocks.sim), 0.0, 1.0);
        }
        if let Ok(mut domain) = q_domain.get_mut(clocks.interaction) {
            *domain = TimeDomain::derived(Some(clocks.real), 0.0, 1.0);
        }
        if let Some(preview) = preview
            && let Ok(mut playback) = q_playback.get_mut(preview.domain)
        {
            *playback = Playback::default();
        }
    }

    let pause_replacement = pending_scene_pause
        .as_deref()
        .is_some_and(|pending| pending.0);
    *transport = crate::TimeTransport::default();
    transport.mode = if pause_replacement {
        crate::TransportMode::Paused
    } else {
        crate::TransportMode::Playing
    };

    // SimTick and completed fixed elapsed time remain continuous across scene
    // changes. Teardown retires the outgoing pacing demand; the new scene
    // anchors its mission epoch at the current completed tick.
    *mission = crate::MissionClock::anchored(epoch_jd, tick.0);
    scene_time.finish_selection_application();
    if let Some(pending_scene_pause) = pending_scene_pause.as_deref_mut() {
        pending_scene_pause.0 = false;
    }
    // Clock entities persist across scene loads, so clear their sample history
    // before resolving the replacement scene's epoch.
    *resolved = ResolvedDomains::default();
    *last = LastClockT::default();
    commands.insert_resource(CelestialTime {
        epoch_jd,
        delta_secs: 0.0,
    });
    bevy::log::info!(
        "[time] scene epoch {source} installed at SimTick={} JD {epoch_jd:.8}, {} steps per second",
        tick.0,
        timeline.hz()
    );
}

register_commands!(
    on_control_animation,
    on_set_simulation_execution_mode,
    on_set_time_transport,
    on_set_simulation_rate,
    on_set_mission_epoch,
    on_set_celestial_clock
);

/// Plugin wiring for the clock tree: components, [`ResolvedDomains`], the resolve
/// system in [`DomainResolveSet`] (`PreUpdate`), [`CelestialTime`] publication,
/// the [`AnimationPreview`] domain, and the clock-control commands. Added by
/// [`TimePlugin`](crate::TimePlugin).
pub(crate) fn build_domain_tree(app: &mut App) {
    app.register_type::<TimeDomain>()
        .register_type::<Playback>()
        .register_type::<TimeBinding>()
        .register_type::<DomainRegime>()
        .register_type::<ClockRoot>()
        .init_resource::<ResolvedDomains>()
        .init_resource::<LastClockT>()
        // The tree resolves in `PreUpdate` from the `WorldTime` published after
        // the preceding fixed loop, before domain consumers read their samples.
        .add_systems(
            PreUpdate,
            advance_and_resolve_domains
                .in_set(DomainResolveSet)
                .after(crate::SimulationAdmissionSet),
        )
        .add_systems(
            PreUpdate,
            write_celestial_time
                .in_set(CelestialTimeSet)
                .after(DomainResolveSet),
        )
        .configure_sets(
            FixedUpdate,
            StepTimeSet
                .after(lunco_core_runtime::SimTickSet)
                .before(lunco_core::RuntimeCycleSet::Simulation),
        )
        .add_systems(
            FixedUpdate,
            publish_step_time
                .in_set(StepTimeSet)
                .run_if(not(resource_exists::<ResolveDrawnTime>)),
        )
        .add_systems(
            Startup,
            (spawn_well_known_clocks, spawn_animation_preview).chain(),
        );
    register_all_commands(app);
}

#[cfg(test)]
mod tests {
    use super::*;

    const EPS: f64 = 1e-9;

    /// Test-only entity handle (`Entity::from_raw_u32` is fallible in this Bevy).
    fn e(n: u32) -> Entity {
        Entity::from_raw_u32(n).unwrap()
    }

    fn snap(parent: Option<Entity>, offset: f64, scale: f64, head: Option<f64>) -> DomainSnapshot {
        DomainSnapshot {
            domain: TimeDomain::derived(parent, offset, scale),
            playback: head.map(|h| Playback {
                head: h,
                ..default()
            }),
            root: None,
        }
    }

    fn root(kind: ClockRoot) -> DomainSnapshot {
        DomainSnapshot {
            domain: TimeDomain::default(),
            playback: None,
            root: Some(kind),
        }
    }

    /// Resolve `domain`'s `t` with no prior frame (so every `dt` starts from `t`).
    fn t_of(m: &HashMap<Entity, DomainSnapshot>, domain: Entity, sim: f64) -> f64 {
        let roots = RootTimes {
            sim_secs: sim,
            wall_secs: 0.0,
        };
        resolve_clocks(m, &HashMap::new(), roots, roots, None)
            .get(&domain)
            .map(|s| s.t)
            .unwrap_or(sim)
    }

    #[test]
    fn control_animation_pauses_seeks_and_rates_independently() {
        let mut pb = Playback::default(); // playing, head 0, rate 1
        // Pause only.
        apply_control_animation(
            &mut pb,
            &ControlAnimation {
                playing: Some(false),
                ..default()
            },
        )
        .unwrap();
        assert!(matches!(pb.mode, TransportMode::Paused));
        assert_eq!(pb.head, 0.0);
        assert_eq!(pb.rate, 1.0);
        // Seek only — leaves the paused mode untouched.
        apply_control_animation(
            &mut pb,
            &ControlAnimation {
                seek_secs: Some(3.5),
                ..default()
            },
        )
        .unwrap();
        assert!(matches!(pb.mode, TransportMode::Paused));
        assert!((pb.head - 3.5).abs() < EPS);
        // Play + rate in one verb.
        apply_control_animation(
            &mut pb,
            &ControlAnimation {
                playing: Some(true),
                rate: Some(2.0),
                ..default()
            },
        )
        .unwrap();
        assert!(matches!(pb.mode, TransportMode::Playing));
        assert!((pb.rate - 2.0).abs() < EPS);
        assert!((pb.head - 3.5).abs() < EPS); // seek preserved

        // A paused preview head does NOT advance with the world delta (scrub holds).
        let held = Playback {
            mode: TransportMode::Paused,
            head: 3.5,
            ..default()
        };
        assert!((step_playhead(&held, 10.0) - 3.5).abs() < EPS);
    }

    #[test]
    fn transport_rate_command_resumes_a_paused_transport() {
        let mut transport = crate::TimeTransport {
            mode: TransportMode::Paused,
            rate: 1.0,
        };
        apply_time_transport(
            &mut transport,
            &SetTimeTransport {
                playing: Some(true),
                rate: Some(8.0),
            },
        )
        .unwrap();
        assert_eq!(transport.mode, TransportMode::Playing);
        assert_eq!(transport.rate, 8.0);
    }

    #[test]
    fn transport_pause_command_leaves_clock_projection_to_the_time_owner() {
        let mut app = App::new();
        app.insert_resource(crate::TimeTransport::default())
            .insert_resource(Time::<Virtual>::default())
            .insert_resource(Time::<Fixed>::from_hz(60.0));
        app.world_mut()
            .resource_mut::<Time<Fixed>>()
            .accumulate_overstep(std::time::Duration::from_millis(20));
        app.init_resource::<crate::lifecycle::SimulationLifecycle>()
            .init_resource::<TransportAuthority>()
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>()
            .add_observer(on_set_time_transport);

        app.world_mut().trigger(SetTimeTransport {
            playing: Some(false),
            rate: None,
        });

        assert_eq!(
            app.world().resource::<crate::TimeTransport>().mode,
            TransportMode::Paused
        );
        assert!(!app.world().resource::<Time<Virtual>>().is_paused());
        assert_eq!(
            app.world().resource::<Time<Fixed>>().overstep(),
            std::time::Duration::from_millis(20)
        );
    }

    #[test]
    fn execution_mode_command_is_independent_of_transport_rate() {
        let mut app = App::new();
        app.insert_resource(lunco_core_runtime::SimulationExecutionMode::Realtime)
            .insert_resource(crate::TimeTransport {
                mode: TransportMode::Playing,
                rate: 4.0,
            })
            .add_observer(on_set_simulation_execution_mode);

        app.world_mut().trigger(SetSimulationExecutionMode {
            mode: lunco_core_runtime::SimulationExecutionMode::MaxSpeed,
        });

        assert_eq!(
            *app.world()
                .resource::<lunco_core_runtime::SimulationExecutionMode>(),
            lunco_core_runtime::SimulationExecutionMode::MaxSpeed
        );
        assert_eq!(app.world().resource::<crate::TimeTransport>().rate, 4.0);
    }

    #[test]
    fn scene_epoch_installation_preserves_the_global_fixed_cycle() {
        let selected_epoch = 2_461_234.5;
        let mut coordinator = lunco_core::SceneTransitionCoordinator::default();
        let transition_id =
            coordinator.start(lunco_core::SceneTransition::load("scene.usda", "/World"));
        let mut app = App::new();
        let mut fixed = Time::<Fixed>::from_hz(60.0);
        fixed.advance_by(std::time::Duration::from_secs(3));
        let mut progress = lunco_core_runtime::SimulationProgress::default();
        progress.acquire(
            lunco_core_runtime::SimulationProgressKey::scene_transition(transition_id),
            "Installing scene epoch",
        );
        app.insert_resource(crate::MissionClock::default())
            .insert_resource(lunco_core_runtime::SimTick(11))
            .init_resource::<lunco_core_runtime::SimulationTimeline>()
            .insert_resource(crate::SceneTimeState {
                transition_id: Some(transition_id),
                phase: crate::SceneTimePhase::Loading,
                selection: None,
            })
            .insert_resource(crate::TimeTransport {
                mode: TransportMode::Paused,
                rate: 4.0,
            })
            .insert_resource(Time::<Virtual>::default())
            .insert_resource(fixed)
            .insert_resource(progress)
            .insert_resource(lunco_core::RuntimeFaults::default())
            .init_resource::<ResolvedDomains>()
            .init_resource::<LastClockT>()
            .add_observer(on_apply_scene_time_selection);

        app.world_mut().trigger(crate::ApplySceneTimeSelection {
            selection: crate::SceneTimeSelection {
                transition_id,
                source: "computer_time",
                epoch_jd: selected_epoch,
                warning: None,
                steps_per_second: lunco_core_runtime::DEFAULT_SIMULATION_HZ as u32,
            },
        });

        let mission = app.world().resource::<crate::MissionClock>();
        assert_eq!(app.world().resource::<lunco_core_runtime::SimTick>().0, 11);
        assert_eq!(mission.anchor.tick0, 11);
        let timeline = app
            .world()
            .resource::<lunco_core_runtime::SimulationTimeline>();
        assert_eq!(mission.epoch_jd(11, timeline), selected_epoch);
        assert_eq!(mission.sim_secs(11, timeline), 0.0);
        assert_eq!(
            app.world().resource::<Time<Fixed>>().elapsed(),
            std::time::Duration::from_secs(3)
        );
        assert_eq!(
            app.world().resource::<Time<Fixed>>().overstep(),
            std::time::Duration::ZERO
        );
        assert_eq!(
            app.world().resource::<crate::TimeTransport>().mode,
            TransportMode::Playing
        );
        assert_eq!(app.world().resource::<crate::TimeTransport>().rate, 1.0);
        assert!(!app.world().resource::<Time<Virtual>>().is_paused());
        assert_eq!(
            app.world().resource::<crate::SceneTimeState>().phase,
            crate::SceneTimePhase::Ready
        );
    }

    #[test]
    fn pause_requested_behind_scene_restart_survives_reset() {
        let mut coordinator = lunco_core::SceneTransitionCoordinator::default();
        let transition_id = coordinator.start(lunco_core::SceneTransition::Restart {
            path: "scene.usda".to_owned(),
            root_prim: "/World".to_owned(),
            reset_document: false,
        });
        let mut app = App::new();
        app.insert_resource(crate::TimeTransport::default())
            .insert_resource(crate::PendingScenePause::default())
            .insert_resource(coordinator)
            .insert_resource(crate::MissionClock::default())
            .insert_resource(lunco_core_runtime::SimTick(0))
            .init_resource::<lunco_core_runtime::SimulationTimeline>()
            .insert_resource(crate::SceneTimeState {
                transition_id: Some(transition_id),
                phase: crate::SceneTimePhase::Loading,
                selection: None,
            })
            .insert_resource(lunco_core::RuntimeFaults::default())
            .insert_resource(Time::<Virtual>::default())
            .insert_resource(Time::<Fixed>::from_hz(60.0))
            .init_resource::<ResolvedDomains>()
            .init_resource::<LastClockT>()
            .init_resource::<lunco_core::RuntimeFaults>();
        app.init_resource::<crate::lifecycle::SimulationLifecycle>()
            .init_resource::<TransportAuthority>()
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>()
            .add_observer(on_set_time_transport);

        app.world_mut().trigger(SetTimeTransport {
            playing: Some(false),
            rate: None,
        });
        app.add_observer(on_apply_scene_time_selection);
        app.world_mut().trigger(crate::ApplySceneTimeSelection {
            selection: crate::SceneTimeSelection {
                transition_id,
                source: "authored",
                epoch_jd: 2_461_234.5,
                warning: None,
                steps_per_second: lunco_core_runtime::DEFAULT_SIMULATION_HZ as u32,
            },
        });
        app.update();

        assert_eq!(
            app.world().resource::<crate::TimeTransport>().mode,
            crate::TransportMode::Paused
        );
        assert!(!app.world().resource::<crate::PendingScenePause>().0);
        assert_eq!(
            app.world().resource::<crate::SceneTimeState>().phase,
            crate::SceneTimePhase::Ready
        );
    }

    #[test]
    fn stale_scene_time_events_cannot_mutate_a_replacement_transition() {
        let mut coordinator = lunco_core::SceneTransitionCoordinator::default();
        let stale_id = coordinator.start(lunco_core::SceneTransition::Load {
            path: "same.usda".to_owned(),
            root_prim: "/World".to_owned(),
        });
        assert!(coordinator.complete(stale_id));
        let current_id = coordinator.start(lunco_core::SceneTransition::Load {
            path: "same.usda".to_owned(),
            root_prim: "/Other".to_owned(),
        });
        let mut scene_time = crate::SceneTimeState::default();
        scene_time.begin_scene_load(current_id);

        let mut app = App::new();
        app.insert_resource(scene_time)
            .insert_resource(crate::TimeTransport::default())
            .insert_resource(crate::MissionClock::default())
            .insert_resource(lunco_core_runtime::SimTick(0))
            .init_resource::<lunco_core_runtime::SimulationTimeline>()
            .init_resource::<Time<Fixed>>()
            .insert_resource(lunco_core::RuntimeFaults::default())
            .init_resource::<ResolvedDomains>()
            .init_resource::<LastClockT>()
            .add_observer(on_apply_scene_time_selection)
            .add_observer(on_scene_transition_failed)
            .add_observer(on_scene_owner_retired)
            .add_observer(on_scene_transition_completed);
        app.world_mut().trigger(crate::ApplySceneTimeSelection {
            selection: crate::SceneTimeSelection {
                transition_id: stale_id,
                source: "authored",
                epoch_jd: 2_461_234.5,
                warning: None,
                steps_per_second: lunco_core_runtime::DEFAULT_SIMULATION_HZ as u32,
            },
        });
        app.world_mut().trigger(lunco_core::SceneTransitionFailed {
            id: stale_id,
            transition: lunco_core::SceneTransition::Load {
                path: "same.usda".to_owned(),
                root_prim: "/World".to_owned(),
            },
            kind: lunco_core::SceneTransitionFailureKind::Error,
            error: "stale failure".to_owned(),
        });
        app.world_mut()
            .trigger(lunco_core::SceneTransitionCompleted {
                id: stale_id,
                transition: lunco_core::SceneTransition::Clear,
            });

        app.world_mut()
            .trigger(lunco_core::SceneOwnerRetired { id: stale_id });

        let state = app.world().resource::<crate::SceneTimeState>();
        assert_eq!(state.transition_id, Some(current_id));
        assert_eq!(state.phase, crate::SceneTimePhase::Loading);
        assert!(state.selection.is_none());
        assert!(!app.world().resource::<lunco_core::RuntimeFaults>().active());
        assert_eq!(
            app.world().resource::<crate::TimeTransport>().mode,
            crate::TransportMode::Playing
        );
    }

    #[test]
    fn a_load_heard_to_start_after_it_settled_leaves_the_clock_ready() {
        let mut coordinator = lunco_core::SceneTransitionCoordinator::default();
        let load = || lunco_core::SceneTransition::Load {
            path: "scene.usda".to_owned(),
            root_prim: "/World".to_owned(),
        };
        let id = coordinator.start(load());
        assert!(coordinator.complete(id));
        let next = coordinator.start(load());
        let mut state = crate::SceneTimeState::default();
        state.begin_scene_load(id);
        state.finish_selection_application();
        let mut app = App::new();
        app.insert_resource(state)
            .add_observer(on_scene_transition_started);
        for (id, phase) in [
            (id, crate::SceneTimePhase::Ready),
            (next, crate::SceneTimePhase::Loading),
        ] {
            app.world_mut().trigger(lunco_core::SceneTransitionStarted {
                id,
                transition: load(),
            });
            assert_eq!(app.world().resource::<crate::SceneTimeState>().phase, phase);
        }
    }

    #[test]
    fn scene_owner_retirement_immediately_stops_its_clock() {
        let mut coordinator = lunco_core::SceneTransitionCoordinator::default();
        let id = coordinator.start(lunco_core::SceneTransition::Clear);
        let mut state = crate::SceneTimeState::default();
        state.begin_scene_load(id);
        state.phase = crate::SceneTimePhase::Ready;
        let mut app = App::new();
        app.insert_resource(state)
            .insert_resource(crate::TimeTransport::default())
            .insert_resource(crate::PendingScenePause(true))
            .add_observer(on_scene_owner_retired);
        app.world_mut()
            .trigger(lunco_core::SceneOwnerRetired { id });
        let state = app.world().resource::<crate::SceneTimeState>();
        assert_eq!(state.phase, crate::SceneTimePhase::NoScene);
        assert_eq!(state.transition_id, None);
        assert_eq!(
            app.world().resource::<crate::TimeTransport>().mode,
            crate::TransportMode::Paused
        );
        assert!(!app.world().resource::<crate::PendingScenePause>().0);
    }

    fn host_following_app() -> App {
        let mut app = App::new();
        app.insert_resource(crate::TimeTransport::default())
            .insert_resource(TransportAuthority::host())
            .init_resource::<crate::SceneTimeState>()
            .init_resource::<crate::lifecycle::SimulationLifecycle>()
            .init_resource::<lunco_core::CommandResults>()
            .init_resource::<lunco_core::ActiveCommandId>()
            .add_observer(on_set_time_transport)
            .add_systems(Update, follow_host_transport);
        app
    }

    fn transport_of(app: &App) -> (TransportMode, f64) {
        let transport = app.world().resource::<crate::TimeTransport>();
        (transport.mode, transport.rate)
    }

    #[test]
    fn a_host_follower_changes_transport_on_the_host_report_only() {
        let mut app = host_following_app();
        app.world_mut().trigger(SetTimeTransport {
            playing: Some(false),
            rate: Some(4.0),
        });
        app.update();
        assert_eq!(
            transport_of(&app),
            (TransportMode::Playing, 1.0),
            "a follower's own command is a request"
        );

        app.insert_resource(TransportAuthority::host_reported(false, 4.0).unwrap());
        app.update();
        assert_eq!(transport_of(&app), (TransportMode::Paused, 4.0));

        app.insert_resource(TransportAuthority::local());
        app.world_mut().trigger(SetTimeTransport {
            playing: Some(true),
            rate: None,
        });
        assert_eq!(transport_of(&app), (TransportMode::Playing, 4.0));
    }

    #[test]
    fn a_host_report_waits_for_the_scene_that_is_selecting_its_epoch() {
        let mut app = host_following_app();
        app.world_mut().resource_mut::<crate::TimeTransport>().mode = TransportMode::Paused;
        app.world_mut()
            .resource_mut::<crate::SceneTimeState>()
            .phase = crate::SceneTimePhase::Loading;
        app.insert_resource(TransportAuthority::host_reported(true, 8.0).unwrap());
        app.update();
        assert_eq!(transport_of(&app), (TransportMode::Paused, 1.0));

        app.world_mut()
            .resource_mut::<crate::SceneTimeState>()
            .phase = crate::SceneTimePhase::Ready;
        app.update();
        assert_eq!(transport_of(&app), (TransportMode::Playing, 8.0));
    }

    #[test]
    fn a_host_report_outside_the_transport_bounds_is_rejected() {
        assert!(TransportAuthority::host_reported(true, crate::MAX_REALTIME_RATE).is_ok());
        assert!(TransportAuthority::host_reported(true, crate::MAX_REALTIME_RATE * 2.0).is_err());
        assert!(TransportAuthority::host_reported(false, f64::NAN).is_err());
    }

    #[test]
    fn transport_rate_command_rejects_rates_outside_supported_range() {
        let mut transport = crate::TimeTransport::default();

        apply_time_transport(
            &mut transport,
            &SetTimeTransport {
                rate: Some(crate::MIN_REALTIME_RATE),
                ..default()
            },
        )
        .unwrap();
        assert_eq!(transport.rate, crate::MIN_REALTIME_RATE);

        apply_time_transport(
            &mut transport,
            &SetTimeTransport {
                rate: Some(crate::MIN_REALTIME_RATE / 2.0),
                ..default()
            },
        )
        .unwrap_err();
        assert_eq!(transport.rate, crate::MIN_REALTIME_RATE);

        apply_time_transport(
            &mut transport,
            &SetTimeTransport {
                rate: Some(crate::MAX_REALTIME_RATE),
                ..default()
            },
        )
        .unwrap();
        assert_eq!(transport.rate, crate::MAX_REALTIME_RATE);

        apply_time_transport(
            &mut transport,
            &SetTimeTransport {
                rate: Some(crate::MAX_REALTIME_RATE + 1.0),
                ..default()
            },
        )
        .unwrap_err();
        assert_eq!(transport.rate, crate::MAX_REALTIME_RATE);

        apply_time_transport(
            &mut transport,
            &SetTimeTransport {
                rate: Some(f64::NAN),
                ..default()
            },
        )
        .unwrap_err();
        assert_eq!(transport.rate, crate::MAX_REALTIME_RATE);
    }

    #[test]
    fn driven_playhead_freezes_with_a_frozen_parent_and_runs_on_a_live_one() {
        // WHY the animation clock is re-parentable at all: a driven playhead
        // advances by its PARENT's delta, so `mode = Playing` is not enough. On a
        // paused sim the parent delta is 0 and the camera sits still with the
        // transport insisting it is playing — which reads as "play is broken".
        let pb = Playback {
            mode: TransportMode::Playing,
            head: 4.0,
            rate: 1.0,
            ..default()
        };
        // Sim-rooted + sim paused ⇒ parent delta 0 ⇒ frozen (the standing shape).
        assert!((step_playhead(&pb, 0.0) - 4.0).abs() < EPS);
        // Wall-rooted ⇒ the parent keeps advancing ⇒ the move runs regardless.
        assert!((step_playhead(&pb, 0.5) - 4.5).abs() < EPS);
    }

    #[test]
    fn control_animation_toggles_looping_and_restarts() {
        // `looping` is reachable as a verb: the field was honoured by
        // `step_playhead` long before anything could set it.
        let mut pb = Playback {
            start: 0.0,
            end: 10.0,
            ..default()
        };
        assert!(!pb.looping);
        apply_control_animation(
            &mut pb,
            &ControlAnimation {
                looping: Some(true),
                ..default()
            },
        )
        .unwrap();
        assert!(pb.looping);
        // ...and it reaches the stepper: past `end` wraps instead of clamping.
        let wrapped = Playback { head: 9.0, ..pb };
        assert!((step_playhead(&wrapped, 2.0) - 1.0).abs() < EPS);
        apply_control_animation(
            &mut pb,
            &ControlAnimation {
                looping: Some(false),
                ..default()
            },
        )
        .unwrap();
        let clamped = Playback { head: 9.0, ..pb };
        assert!((step_playhead(&clamped, 2.0) - 10.0).abs() < EPS);

        // Restart = seek-to-start + play in ONE verb (the HUD's ⏮ button).
        // Range starts late on purpose: seeking a literal 0.0 here would land
        // outside [start, end] and snap forward on the next step.
        let mut late = Playback {
            start: 5.0,
            end: 20.0,
            mode: TransportMode::Paused,
            head: 17.0,
            ..default()
        };
        let restart_to = late.start;
        apply_control_animation(
            &mut late,
            &ControlAnimation {
                playing: Some(true),
                seek_secs: Some(restart_to),
                ..default()
            },
        )
        .unwrap();
        assert!(matches!(late.mode, TransportMode::Playing));
        assert!((late.head - 5.0).abs() < EPS);
        assert!((step_playhead(&late, 1.0) - 6.0).abs() < EPS); // runs forward from start
    }

    #[test]
    fn derived_domain_scales_the_world_clock() {
        // factory at 100×: local = 100·world.
        assert!((derived_local_t(0.0, 100.0, 3.0) - 300.0).abs() < EPS);
        // with an offset.
        assert!((derived_local_t(5.0, 2.0, 10.0) - 25.0).abs() < EPS);
    }

    #[test]
    fn nested_derived_domains_compose_scales() {
        let world = e(1);
        let outer = e(2); // scale 2 of world
        let inner = e(3); // scale 3 of outer → 6× world
        let _ = world;
        let mut m = HashMap::new();
        m.insert(outer, snap(None, 0.0, 2.0, None));
        m.insert(inner, snap(Some(outer), 0.0, 3.0, None));
        // world_secs = 10 → outer 20 → inner 60.
        assert!((t_of(&m, inner, 10.0) - 60.0).abs() < EPS);
        assert!((t_of(&m, outer, 10.0) - 20.0).abs() < EPS);
    }

    #[test]
    fn driven_domain_returns_its_head_not_the_chain() {
        let d = e(7);
        let mut m = HashMap::new();
        // A driven head with no prior frame gets parent delta 0 → holds at its head,
        // regardless of world_secs.
        m.insert(d, snap(None, 0.0, 1.0, Some(42.0)));
        assert!((t_of(&m, d, 1000.0) - 42.0).abs() < EPS);
    }

    #[test]
    fn unknown_or_cyclic_domain_falls_back_to_world() {
        let a = e(8);
        let b = e(9);
        let mut m = HashMap::new();
        // a → b → a cycle: depth cap returns world_secs.
        m.insert(a, snap(Some(b), 0.0, 1.0, None));
        m.insert(b, snap(Some(a), 0.0, 1.0, None));
        assert!((t_of(&m, a, 5.0) - 5.0).abs() < 1e-6);
        // Missing domain → world_secs.
        assert!((t_of(&m, e(99), 5.0) - 5.0).abs() < EPS);
    }

    /// The load-bearing property of the whole design (doc 19 §11a): a frozen
    /// ancestor freezes its subtree **structurally**, with no `paused` flag and no
    /// propagation pass. `parent_t` simply stops changing, so `child_t` does too.
    #[test]
    fn a_frozen_parent_freezes_its_whole_subtree_with_no_flag() {
        let sim = e(1);
        let child = e(2);
        let grandchild = e(3);
        let mut m = HashMap::new();
        m.insert(sim, root(ClockRoot::Tick));
        m.insert(child, snap(Some(sim), 0.0, 1.0, None));
        m.insert(grandchild, snap(Some(child), 0.0, 60.0, None)); // 60× the parent

        let roots_running = RootTimes {
            sim_secs: 10.0,
            wall_secs: 99.0,
        };
        let a = resolve_clocks(&m, &HashMap::new(), roots_running, roots_running, Some(sim));
        assert!((a[&grandchild].t - 600.0).abs() < EPS);

        // Sim paused: sim_secs stops at 10 while WALL time keeps running (99 → 123).
        // Everything under `sim` must hold — including the 60× child.
        let last: HashMap<Entity, f64> = a.iter().map(|(&k, s)| (k, s.t)).collect();
        let roots_paused = RootTimes {
            sim_secs: 10.0,
            wall_secs: 123.0,
        };
        let b = resolve_clocks(&m, &last, roots_paused, roots_running, Some(sim));
        assert!((b[&grandchild].t - 600.0).abs() < EPS);
        assert!(
            b[&grandchild].dt.abs() < EPS,
            "a frozen subtree must report dt = 0"
        );
        assert!(b[&child].dt.abs() < EPS);
    }

    /// A WALL-rooted interaction clock keeps running while the sim is paused.
    #[test]
    fn a_wall_rooted_clock_survives_a_sim_pause() {
        let sim = e(1);
        let real = e(2);
        let interaction = e(3);
        let mut m = HashMap::new();
        m.insert(sim, root(ClockRoot::Tick));
        m.insert(real, root(ClockRoot::Wall));
        m.insert(interaction, snap(Some(real), 0.0, 1.0, None));

        let r1 = RootTimes {
            sim_secs: 10.0,
            wall_secs: 100.0,
        };
        let a = resolve_clocks(&m, &HashMap::new(), r1, r1, Some(sim));
        let last: HashMap<Entity, f64> = a.iter().map(|(&k, s)| (k, s.t)).collect();

        // Sim frozen (10 → 10), wall advances (100 → 100.25).
        let r2 = RootTimes {
            sim_secs: 10.0,
            wall_secs: 100.25,
        };
        let b = resolve_clocks(&m, &last, r2, r1, Some(sim));
        assert!((b[&sim].dt).abs() < EPS, "the sim clock is paused");
        assert!(
            (b[&interaction].dt - 0.25).abs() < EPS,
            "the interaction clock must keep ticking through a sim pause"
        );
    }

    #[test]
    fn celestial_clock_scales_world_time_and_freezes_with_its_parent() {
        let sim = e(11);
        let real = e(12);
        let celestial = e(13);
        let mut domains = HashMap::new();
        domains.insert(sim, root(ClockRoot::Tick));
        domains.insert(real, root(ClockRoot::Wall));
        domains.insert(celestial, snap(Some(sim), 0.0, 100_000.0, None));

        let roots_before = RootTimes {
            sim_secs: 25.0,
            wall_secs: 100.0,
        };
        let first = resolve_clocks(
            &domains,
            &HashMap::new(),
            roots_before,
            roots_before,
            Some(sim),
        );
        let previous = first.iter().map(|(&id, sample)| (id, sample.t)).collect();

        let roots_after = RootTimes {
            sim_secs: 25.01,
            wall_secs: 100.01,
        };
        let next = resolve_clocks(&domains, &previous, roots_after, roots_before, Some(sim));

        assert!((next[&sim].dt - 0.01).abs() < 1e-6);
        assert!((next[&celestial].dt - 1_000.0).abs() < 1e-6);

        let frozen = RootTimes {
            sim_secs: 25.01,
            wall_secs: 100.5,
        };
        let latest: HashMap<Entity, f64> =
            next.iter().map(|(&id, sample)| (id, sample.t)).collect();
        let paused = resolve_clocks(&domains, &latest, frozen, roots_after, Some(sim));
        assert_eq!(paused[&celestial].dt, 0.0);
    }

    #[test]
    fn fixed_celestial_epoch_uses_tick_and_rejects_unbound_domains() {
        use bevy::ecs::system::SystemState;
        let mut world = World::new();
        let real = world.spawn((TimeDomain::default(), ClockRoot::Wall)).id();
        let sim = world.spawn((TimeDomain::default(), ClockRoot::Tick)).id();
        let celestial = world
            .spawn(TimeDomain::derived(Some(sim), 12.0, 100_000.0))
            .id();
        world.insert_resource(Clocks {
            real,
            sim,
            interaction: real,
            celestial,
        });
        let mission = crate::MissionClock::anchored(2_451_545.0, 100);
        world.insert_resource(mission);
        let timeline = lunco_core_runtime::SimulationTimeline::default();
        world.insert_resource(timeline.clone());
        // Presentation views deliberately do not advance during this burst.
        world.insert_resource(WorldTime::default());
        world.insert_resource(ResolvedDomains::default());
        let mut state: SystemState<CelestialClock> = SystemState::new(&mut world);
        for tick in [100, 101, 164, 1000, 1000] {
            let clock = state.get(&world).unwrap();
            let snapshots = HashMap::from([
                (sim, root(ClockRoot::Tick)),
                (celestial, snap(Some(sim), 12.0, 100_000.0, None)),
            ]);
            let roots = RootTimes {
                sim_secs: mission.sim_secs(tick, &timeline),
                wall_secs: 999.0,
            };
            let resolved = resolve_clocks(&snapshots, &HashMap::new(), roots, roots, Some(sim));
            let expected = mission.mission_epoch0_jd + resolved[&celestial].t / crate::SECS_PER_DAY;
            assert_eq!(
                clock.epoch_at_tick(lunco_core_runtime::SimTick(tick)),
                Ok(expected)
            );
        }
        world.get_mut::<TimeDomain>(celestial).unwrap().parent = Some(real);
        assert!(
            state
                .get(&world)
                .unwrap()
                .epoch_at_tick(lunco_core_runtime::SimTick(1000))
                .is_err()
        );
        world.get_mut::<TimeDomain>(celestial).unwrap().parent = Some(sim);
        world.entity_mut(celestial).insert(Playback::default());
        assert!(
            state
                .get(&world)
                .unwrap()
                .epoch_at_tick(lunco_core_runtime::SimTick(1000))
                .is_err()
        );
        world.entity_mut(celestial).remove::<Playback>();
        world.get_mut::<TimeDomain>(celestial).unwrap().scale = f64::NAN;
        assert!(
            state
                .get(&world)
                .unwrap()
                .epoch_at_tick(lunco_core_runtime::SimTick(1000))
                .is_err()
        );
    }

    /// Several ticks can run before the per-frame snapshot is refreshed. A rate
    /// change between them starts from the tick reached, not from the snapshot:
    /// at 1000x each tick the snapshot is behind would turn the sky back 17 s.
    #[test]
    fn a_rate_change_keeps_the_celestial_epoch_of_the_current_tick() {
        use bevy::ecs::system::SystemState;
        let mut app = App::new();
        app.add_observer(on_set_celestial_clock);
        let world = app.world_mut();
        let real = world.spawn((TimeDomain::default(), ClockRoot::Wall)).id();
        let sim = world.spawn((TimeDomain::default(), ClockRoot::Tick)).id();
        let celestial = world
            .spawn(TimeDomain::derived(Some(sim), 12.0, 1_000.0))
            .id();
        world.insert_resource(Clocks {
            real,
            sim,
            interaction: real,
            celestial,
        });
        let mission = crate::MissionClock::anchored(2_451_545.0, 100);
        let timeline = lunco_core_runtime::SimulationTimeline::default();
        let snapshot_s = mission.sim_secs(160, &timeline);
        let sample = |t| ClockSample { t, dt: 0.0 };
        world.insert_resource(ResolvedDomains(HashMap::from([
            (sim, sample(snapshot_s)),
            (celestial, sample(12.0 + 1_000.0 * snapshot_s)),
        ])));
        world.insert_resource(mission);
        world.insert_resource(timeline.clone());
        world.insert_resource(lunco_core_runtime::SimTick(163));
        world.init_resource::<lunco_core::CommandResults>();
        world.init_resource::<lunco_core::ActiveCommandId>();

        let mut state: SystemState<CelestialClock> = SystemState::new(world);
        let mut seconds = |world: &World, tick| {
            state
                .get(world)
                .unwrap()
                .j2000_seconds_at_tick(lunco_core_runtime::SimTick(tick))
                .unwrap()
        };
        let before = seconds(world, 163);
        world.trigger(SetCelestialClock {
            scale: Some(1.0),
            ..default()
        });
        assert!((seconds(world, 163) - before).abs() < 1e-6);
        let step = mission.sim_secs(164, &timeline) - mission.sim_secs(163, &timeline);
        assert!((seconds(world, 164) - before - step).abs() < 1e-6);
    }

    /// A window draws between the last two ticks. After a rate change it still
    /// samples times from before it, and those keep the rate they passed at.
    #[test]
    fn a_rate_change_leaves_the_times_before_it() {
        let (sim, celestial) = (e(1), e(2));
        let mut domain = TimeDomain::derived(Some(sim), 12.0, 1_000.0);
        let drawn = |domain: TimeDomain, sim_secs| {
            let mut clocks = HashMap::from([(sim, root(ClockRoot::Tick))]);
            clocks.insert(
                celestial,
                DomainSnapshot {
                    domain,
                    playback: None,
                    root: None,
                },
            );
            t_of(&clocks, celestial, sim_secs)
        };
        let (before, at) = (drawn(domain, 4.99), drawn(domain, 5.0));
        domain.change_rate(1.0, 5.0);
        assert!((drawn(domain, 4.99) - before).abs() < EPS);
        assert!((drawn(domain, 5.0) - at).abs() < EPS);
        assert!((drawn(domain, 5.5) - at - 0.5).abs() < EPS);

        // Two changes at one moment: the first never held.
        domain.change_rate(60.0, 5.0);
        assert!((drawn(domain, 4.99) - before).abs() < EPS);
        assert!((drawn(domain, 5.5) - at - 30.0).abs() < EPS);
    }

    /// A driven playhead advances by its PARENT's delta — so a pause reaches driven
    /// clocks too, without anyone propagating a flag into them.
    #[test]
    fn driven_head_advances_by_parent_delta_and_holds_when_parent_freezes() {
        let sim = e(1);
        let d = e(2);
        let mut m = HashMap::new();
        m.insert(sim, root(ClockRoot::Tick));
        m.insert(
            d,
            DomainSnapshot {
                domain: TimeDomain::derived(Some(sim), 0.0, 1.0),
                playback: Some(Playback::replay(0.0, 0.0, 2.0, false)), // 2×
                root: None,
            },
        );

        // Frame 1 establishes the baseline (no prior frame ⇒ parent delta 0).
        let r1 = RootTimes {
            sim_secs: 5.0,
            wall_secs: 0.0,
        };
        let a = resolve_clocks(&m, &HashMap::new(), r1, r1, Some(sim));
        let last: HashMap<Entity, f64> = a.iter().map(|(&k, s)| (k, s.t)).collect();

        // Sim advances 5 → 8 (delta 3); the 2× head advances 6.
        let r2 = RootTimes {
            sim_secs: 8.0,
            wall_secs: 0.0,
        };
        let b = resolve_clocks(&m, &last, r2, r1, Some(sim));
        assert!((b[&d].t - 6.0).abs() < EPS);

        // The live system writes the advanced head back onto the `Playback` component,
        // so the next frame's snapshot carries it. Model that here.
        m.get_mut(&d).unwrap().playback.as_mut().unwrap().head = b[&d].t;

        // Sim pauses (8 → 8): the head holds, even though it is "Playing".
        let last2: HashMap<Entity, f64> = b.iter().map(|(&k, s)| (k, s.t)).collect();
        let c = resolve_clocks(&m, &last2, r2, r2, Some(sim));
        assert!((c[&d].t - 6.0).abs() < EPS);
        assert!(c[&d].dt.abs() < EPS);
    }

    #[test]
    fn playhead_advances_by_world_delta_times_rate() {
        let pb = Playback::replay(0.0, 0.0, 2.0, false); // unbounded, 2×
        assert!((step_playhead(&pb, 1.0) - 2.0).abs() < EPS);
    }

    #[test]
    fn paused_playhead_holds() {
        let mut pb = Playback::replay(0.0, 0.0, 2.0, false);
        pb.mode = TransportMode::Paused;
        pb.head = 5.0;
        assert!((step_playhead(&pb, 10.0) - 5.0).abs() < EPS);
    }

    #[test]
    fn looping_playhead_wraps_into_range() {
        let mut pb = Playback::replay(0.0, 10.0, 1.0, true);
        pb.head = 9.0;
        // 9 + 3 = 12 → wraps to 2.
        assert!((step_playhead(&pb, 3.0) - 2.0).abs() < EPS);
    }

    #[test]
    fn domain_time_uses_world_only_when_unbound() {
        let world = WorldTime {
            sim_secs: 12.5,
            ..Default::default()
        };
        let domain = e(7);
        let empty = ResolvedDomains::default();

        assert_eq!(domain_time(&empty, None, &world), Some(12.5));
        assert_eq!(
            domain_time(&empty, Some(&TimeBinding { domain }), &world),
            None,
            "a stale explicit binding must not silently switch to world time"
        );

        let resolved = ResolvedDomains(HashMap::from([(domain, ClockSample { t: 4.25, dt: 0.5 })]));
        assert_eq!(
            domain_time(&resolved, Some(&TimeBinding { domain }), &world),
            Some(4.25)
        );
    }

    #[test]
    fn one_shot_playhead_clamps_at_end() {
        let mut pb = Playback::replay(0.0, 10.0, 1.0, false);
        pb.head = 9.0;
        assert!((step_playhead(&pb, 5.0) - 10.0).abs() < EPS);
    }

    /// End-to-end of the real Bevy system: a derived domain scales the world
    /// clock; a driven domain's head advances by the world delta — both land in
    /// `ResolvedDomains` for the sampler.
    #[test]
    fn resolve_system_populates_resolved_domains() {
        let mut app = App::new();
        app.init_resource::<WorldTime>()
            .init_resource::<ResolvedDomains>()
            .init_resource::<LastClockT>()
            .init_resource::<Time<bevy::time::Real>>()
            .add_systems(Update, advance_and_resolve_domains);

        app.world_mut().resource_mut::<WorldTime>().sim_secs = 10.0;
        let derived = app
            .world_mut()
            .spawn(TimeDomain::derived(None, 0.0, 2.0))
            .id();
        let driven = app
            .world_mut()
            .spawn((
                TimeDomain::default(),
                Playback::replay(0.0, 0.0, 1.0, false),
            ))
            .id();

        app.update();

        let resolved = app.world().resource::<ResolvedDomains>();
        // Derived: parent defaults to the sim root ⇒ 2·world = 20.
        assert_eq!(resolved.get(derived), Some(20.0));
        // Driven: head advanced by the sim delta (10 − 0)·rate = 10.
        assert_eq!(resolved.get(driven), Some(10.0));

        // Second frame: sim advances 10 → 15, so the 1× head advances by another 5.
        app.world_mut().resource_mut::<WorldTime>().sim_secs = 15.0;
        app.update();
        let resolved = app.world().resource::<ResolvedDomains>();
        assert_eq!(resolved.get(derived), Some(30.0));
        assert_eq!(resolved.get(driven), Some(15.0));
        assert_eq!(resolved.delta(driven), 5.0);

        // Third frame: the sim clock HOLDS ⇒ the driven head holds too, with dt = 0.
        // A pause reaches a driven clock with no flag, purely because its parent
        // stopped advancing.
        app.update();
        let resolved = app.world().resource::<ResolvedDomains>();
        assert_eq!(resolved.get(driven), Some(15.0));
        assert_eq!(resolved.delta(driven), 0.0);
    }

    /// The simulation resolves its clocks on whole ticks; a World that only
    /// draws it resolves them at the moment it draws between two.
    #[test]
    fn a_drawing_world_resolves_its_clocks_between_ticks() {
        let mut app = App::new();
        app.insert_resource(WorldTime {
            sim_secs: 10.0,
            ..default()
        })
        .insert_resource(SimulationPresentationTime {
            sim_secs: 9.25,
            ..default()
        })
        .init_resource::<Time<bevy::time::Real>>()
        .init_resource::<LastClockT>()
        .init_resource::<ResolvedDomains>()
        .add_systems(Startup, spawn_well_known_clocks)
        .add_systems(Update, advance_and_resolve_domains);
        app.update();
        let celestial = app.world().resource::<Clocks>().celestial;
        let at = |app: &App| app.world().resource::<ResolvedDomains>().get(celestial);
        assert_eq!(at(&app), Some(10.0));

        app.init_resource::<ResolveDrawnTime>();
        app.update();
        assert_eq!(at(&app), Some(9.25));
    }

    /// The simulation reads the start of each step. A World that only draws has
    /// placed its planets before it presents a tick, so the tick must leave the
    /// drawn moment alone, or the camera's level jumps against them.
    #[test]
    fn presenting_a_tick_keeps_the_drawn_sky() {
        let sky_after_a_step = |draws: bool| {
            let mut app = App::new();
            app.insert_resource(lunco_core_runtime::SimTick(600))
                .init_resource::<lunco_core_runtime::SimulationTimeline>()
                .init_resource::<crate::MissionClock>()
                .init_resource::<WorldTime>();
            build_domain_tree(&mut app);
            if draws {
                app.init_resource::<ResolveDrawnTime>();
            }
            app.world_mut().run_schedule(Startup);
            let drawn = CelestialTime {
                epoch_jd: 2_461_000.25,
                delta_secs: 0.004,
            };
            app.insert_resource(drawn);
            app.world_mut().run_schedule(FixedUpdate);
            (
                app.world().resource::<CelestialTime>().epoch_jd,
                drawn.epoch_jd,
            )
        };
        let (sky, drawn) = sky_after_a_step(true);
        assert_eq!(sky, drawn);
        let (sky, drawn) = sky_after_a_step(false);
        assert_ne!(sky, drawn, "a step of the simulation reads its own start");
    }

    /// CelestialTime is a scaled child of the deterministic WorldTime root.
    #[test]
    fn well_known_clocks_spawn_in_the_documented_shape() {
        let mut app = App::new();
        app.add_systems(Startup, spawn_well_known_clocks);
        app.update();

        let clocks = *app.world().resource::<Clocks>();
        let w = app.world();
        assert_eq!(w.get::<ClockRoot>(clocks.real), Some(&ClockRoot::Wall));
        assert_eq!(w.get::<ClockRoot>(clocks.sim), Some(&ClockRoot::Tick));
        assert_eq!(w.get::<ClockRoot>(clocks.celestial), None);
        assert_eq!(
            w.get::<TimeDomain>(clocks.celestial).unwrap().parent,
            Some(clocks.sim)
        );
        // The interaction clock hangs off the wall root — that is what keeps the
        // avatar moving while the sim is paused.
        assert_eq!(
            w.get::<TimeDomain>(clocks.interaction).unwrap().parent,
            Some(clocks.real)
        );
    }
}
