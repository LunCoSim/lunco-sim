//! The simulation rate and the tick-to-seconds mapping it defines.
//!
//! A tick is one fixed simulation step. Its duration is the live simulation
//! rate, which a typed command may change at a tick boundary. The timeline
//! keeps every rate segment, so any tick maps to the same seconds before and
//! after a change: time stays continuous and only later intervals use the new
//! step.

use bevy::prelude::{Reflect, Resource};

use crate::SimTick;

/// Simulation rate of a new world and of every scene until a command changes it.
pub const DEFAULT_SIMULATION_HZ: f64 = 60.0;

/// Lowest admitted simulation rate.
pub const MIN_SIMULATION_HZ: f64 = 1.0;

/// Highest admitted simulation rate. A stiff joint or a fast control loop can
/// run at 1 kHz instead of being bounded by a 60 Hz tick.
pub const MAX_SIMULATION_HZ: f64 = 10_000.0;

/// Validate a requested simulation rate.
pub fn validate_simulation_hz(hz: f64) -> Result<f64, String> {
    if !hz.is_finite() || !(MIN_SIMULATION_HZ..=MAX_SIMULATION_HZ).contains(&hz) {
        return Err(format!(
            "simulation rate {hz:?} Hz must be finite and within {MIN_SIMULATION_HZ}..={MAX_SIMULATION_HZ} Hz"
        ));
    }
    Ok(hz)
}

/// One constant-rate stretch of a timeline, starting at `tick0`.
#[derive(Debug, Clone, Copy, PartialEq, Reflect)]
pub struct RateSegment {
    /// First tick boundary of this stretch.
    pub tick0: u64,
    /// Seconds at `tick0`.
    pub secs0: f64,
    /// Ticks per second within this stretch.
    pub hz: f64,
    /// Seconds per tick within this stretch, `1 / hz`.
    pub secs_per_tick: f64,
}

impl RateSegment {
    fn new(tick0: u64, secs0: f64, hz: f64) -> Self {
        Self {
            tick0,
            secs0,
            hz,
            secs_per_tick: 1.0 / hz,
        }
    }

    fn seconds_at(&self, tick: f64) -> f64 {
        self.secs0 + (tick - self.tick0 as f64) * self.secs_per_tick
    }
}

/// Change the simulation rate at boundary `at` and move the fixed schedule
/// onto the new step. The fixed loop expends whole steps, so a change made
/// between two ticks applies from the next one.
pub fn set_simulation_rate(
    timeline: &mut SimulationTimeline,
    fixed: &mut bevy::prelude::Time<bevy::prelude::Fixed>,
    at: SimTick,
    hz: f64,
) -> Result<(), String> {
    timeline.change_rate(at, hz)?;
    fixed.set_timestep(std::time::Duration::from_secs_f64(timeline.secs_per_tick()));
    Ok(())
}

/// Piecewise-constant tick rate: the authoritative mapping from tick boundaries
/// to seconds. Segments are ordered by `tick0`; the first starts at tick 0.
#[derive(Debug, Clone, PartialEq, Reflect)]
pub struct RateTimeline {
    segments: Vec<RateSegment>,
}

impl Default for RateTimeline {
    fn default() -> Self {
        Self::new(DEFAULT_SIMULATION_HZ)
    }
}

impl RateTimeline {
    /// A timeline running at `hz` from tick 0. `hz` must already be validated.
    pub fn new(hz: f64) -> Self {
        Self {
            segments: vec![RateSegment::new(0, 0.0, hz)],
        }
    }

    fn current(&self) -> &RateSegment {
        self.segments
            .last()
            .expect("a rate timeline always holds its first segment")
    }

    fn segment_at(&self, tick: f64) -> &RateSegment {
        let index = self
            .segments
            .partition_point(|segment| segment.tick0 as f64 <= tick);
        &self.segments[index.saturating_sub(1)]
    }

    /// Current rate, in ticks per second.
    pub fn hz(&self) -> f64 {
        self.current().hz
    }

    /// Current tick duration, in seconds.
    pub fn secs_per_tick(&self) -> f64 {
        self.current().secs_per_tick
    }

    /// Rate of the interval that ends at boundary `end`.
    pub fn interval_hz(&self, end: u64) -> f64 {
        self.segment_at(end.saturating_sub(1) as f64).hz
    }

    /// Duration of the interval that ends at boundary `end`.
    pub fn interval_secs_per_tick(&self, end: u64) -> f64 {
        self.segment_at(end.saturating_sub(1) as f64).secs_per_tick
    }

    /// Seconds at tick boundary `tick`.
    pub fn seconds_at(&self, tick: u64) -> f64 {
        self.segment_at(tick as f64).seconds_at(tick as f64)
    }

    /// Seconds at a fractional tick position, for presentation samples
    /// between completed boundaries.
    pub fn seconds_at_fractional(&self, tick: f64) -> f64 {
        self.segment_at(tick).seconds_at(tick)
    }

    /// Elapsed time of the fixed schedule after `tick` steps. The schedule
    /// adds its timestep, the segment's step rounded to a whole `Duration`,
    /// once per tick, so this sums each segment's rounded step.
    pub fn fixed_elapsed(&self, tick: u64) -> std::time::Duration {
        let mut elapsed = std::time::Duration::ZERO;
        for (index, segment) in self.segments.iter().enumerate() {
            if tick <= segment.tick0 {
                break;
            }
            let end = self
                .segments
                .get(index + 1)
                .map_or(tick, |next| next.tick0.min(tick));
            let steps = u32::try_from(end - segment.tick0)
                .expect("a fixed-schedule segment spans fewer than u32::MAX ticks");
            elapsed += std::time::Duration::from_secs_f64(segment.secs_per_tick) * steps;
        }
        elapsed
    }

    /// Signed seconds from `origin` to `tick`. Within one segment this is the
    /// tick distance times that segment's step.
    pub fn seconds_between(&self, origin: u64, tick: u64) -> f64 {
        let from = self.segment_at(origin as f64);
        let to = self.segment_at(tick as f64);
        if from.tick0 == to.tick0 {
            SimTick(tick).wrapping_diff(SimTick(origin)) as f64 * to.secs_per_tick
        } else {
            self.seconds_at(tick) - self.seconds_at(origin)
        }
    }

    /// Signed seconds from boundary `origin` to a fractional tick position.
    pub fn seconds_between_fractional(&self, origin: u64, tick: f64) -> f64 {
        let from = self.segment_at(origin as f64);
        let to = self.segment_at(tick);
        if from.tick0 == to.tick0 {
            (tick - origin as f64) * to.secs_per_tick
        } else {
            self.seconds_at_fractional(tick) - self.seconds_at(origin)
        }
    }

    /// Use `hz` for every interval starting at or after boundary `at`.
    /// `at` must not precede the current segment.
    pub fn change_rate(&mut self, at: u64, hz: f64) -> Result<(), String> {
        let hz = validate_simulation_hz(hz)?;
        let current = *self.current();
        if at < current.tick0 {
            return Err(format!(
                "simulation rate change at tick {at} precedes the current segment at tick {}",
                current.tick0
            ));
        }
        if hz.to_bits() == current.hz.to_bits() {
            return Ok(());
        }
        let secs0 = current.seconds_at(at as f64);
        if at == current.tick0 {
            // A second change at one boundary replaces the first.
            if self.segments.len() == 1 {
                self.segments[0] = RateSegment::new(0, 0.0, hz);
                return Ok(());
            }
            self.segments.pop();
            if hz.to_bits() == self.current().hz.to_bits() {
                return Ok(());
            }
        }
        self.segments.push(RateSegment::new(at, secs0, hz));
        Ok(())
    }
}

/// The authoritative simulation rate of this World.
///
/// The `SetSimulationRate` command changes it at a tick boundary; the
/// fixed schedule's timestep follows it. Every conversion from ticks to
/// simulation seconds reads this timeline. An owner that cannot follow a rate
/// change holds a lock, and changes are rejected while it does.
#[derive(Resource, Debug, Clone, Default, PartialEq, Reflect)]
pub struct SimulationTimeline {
    timeline: RateTimeline,
    locks: Vec<(String, String)>,
    tick_adoptions: u64,
}

impl SimulationTimeline {
    /// The tick-to-seconds mapping.
    pub fn rates(&self) -> &RateTimeline {
        &self.timeline
    }

    /// Current rate, in ticks per second.
    pub fn hz(&self) -> f64 {
        self.timeline.hz()
    }

    /// Current tick duration, in seconds.
    pub fn secs_per_tick(&self) -> f64 {
        self.timeline.secs_per_tick()
    }

    /// Seconds at tick boundary `tick`.
    pub fn seconds_at(&self, tick: SimTick) -> f64 {
        self.timeline.seconds_at(tick.0)
    }

    /// Change the rate for intervals starting at boundary `at`.
    pub fn change_rate(&mut self, at: SimTick, hz: f64) -> Result<(), String> {
        if let Some((owner, reason)) = self.locks.first() {
            // A lock holds the current rate, so a request for that rate is
            // already satisfied; only another rate is a change.
            let held = self.timeline.hz();
            if validate_simulation_hz(hz)?.to_bits() == held.to_bits() {
                return Ok(());
            }
            return Err(format!(
                "simulation rate is fixed at {held} Hz by {owner} ({reason}); {hz} Hz was requested"
            ));
        }
        self.timeline.change_rate(at.0, hz)
    }

    /// Hold the rate fixed while `owner` cannot follow a change.
    pub fn lock(&mut self, owner: impl Into<String>, reason: impl Into<String>) {
        let owner = owner.into();
        let reason = reason.into();
        match self.locks.iter_mut().find(|(held, _)| *held == owner) {
            Some(lock) => lock.1 = reason,
            None => self.locks.push((owner, reason)),
        }
    }

    /// Release `owner`'s lock.
    pub fn unlock(&mut self, owner: &str) {
        self.locks.retain(|(held, _)| held != owner);
    }

    /// Move `tick` to `adopted`, the tick of the clock this World follows.
    ///
    /// A network client takes its host's tick this way. The interval between
    /// the two values is not simulated here, so every [`crate::TickClock`]
    /// stays frozen across the move and continues from the adopted tick.
    pub fn adopt_tick(&mut self, tick: &mut SimTick, adopted: SimTick) {
        if *tick != adopted {
            *tick = adopted;
            self.tick_adoptions = self.tick_adoptions.wrapping_add(1);
        }
    }

    /// Number of ticks adopted through [`Self::adopt_tick`].
    pub fn tick_adoptions(&self) -> u64 {
        self.tick_adoptions
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_rate_matches_the_tick_lattice() {
        let timeline = RateTimeline::default();
        for tick in [0, 1, 7, 60, 12_345, 60_000] {
            assert_eq!(
                timeline.seconds_at(tick),
                tick as f64 * (1.0 / DEFAULT_SIMULATION_HZ)
            );
        }
        assert_eq!(timeline.seconds_at(60_000), 1000.0);
        assert_eq!(
            timeline.seconds_between(1_000, 1_060),
            60.0 * (1.0 / DEFAULT_SIMULATION_HZ)
        );
        assert_eq!(timeline.seconds_between(1_060, 1_000), -1.0);
    }

    #[test]
    fn a_rate_change_keeps_earlier_times_and_steps_later_intervals() {
        let mut timeline = RateTimeline::default();
        timeline.change_rate(120, 30.0).unwrap();
        assert_eq!(timeline.seconds_at(60), 1.0);
        assert_eq!(timeline.seconds_at(120), 2.0);
        assert_eq!(timeline.seconds_at(150), 3.0);
        assert_eq!(timeline.interval_secs_per_tick(120), 1.0 / 60.0);
        assert_eq!(timeline.interval_secs_per_tick(121), 1.0 / 30.0);
        assert_eq!(timeline.seconds_between(60, 150), 2.0);
        assert_eq!(timeline.seconds_at_fractional(120.5), 2.0 + 0.5 / 30.0);
        assert_eq!(timeline.hz(), 30.0);
        let fixed = |hz: f64| std::time::Duration::from_secs_f64(1.0 / hz);
        assert_eq!(timeline.fixed_elapsed(0), std::time::Duration::ZERO);
        assert_eq!(timeline.fixed_elapsed(60), fixed(60.0) * 60);
        assert_eq!(
            timeline.fixed_elapsed(150),
            fixed(60.0) * 120 + fixed(30.0) * 30
        );

        // A second change at the same boundary replaces the pending segment.
        timeline.change_rate(120, 120.0).unwrap();
        assert_eq!(timeline.seconds_at(240), 3.0);
        assert!(timeline.change_rate(119, 60.0).is_err());
        assert!(timeline.change_rate(130, 0.0).is_err());
        assert!(timeline.change_rate(130, f64::NAN).is_err());
        assert!(timeline.change_rate(130, MAX_SIMULATION_HZ * 2.0).is_err());
        assert_eq!(timeline.hz(), 120.0);
    }

    #[test]
    fn a_lock_rejects_rate_changes_until_released() {
        let mut timeline = SimulationTimeline::default();
        timeline.lock("networking", "peers share the host tick");
        let error = timeline.change_rate(SimTick(10), 30.0).unwrap_err();
        assert!(error.contains("networking"), "{error}");
        assert!(error.contains("30 Hz was requested"), "{error}");
        // The rate the lock holds is no change: every scene without its own
        // step rate asks for it at load.
        timeline
            .change_rate(SimTick(10), DEFAULT_SIMULATION_HZ)
            .unwrap();
        assert_eq!(timeline.hz(), DEFAULT_SIMULATION_HZ);
        assert!(timeline.change_rate(SimTick(10), f64::NAN).is_err());
        timeline.unlock("networking");
        timeline.change_rate(SimTick(10), 30.0).unwrap();
        assert_eq!(timeline.hz(), 30.0);
    }
}
