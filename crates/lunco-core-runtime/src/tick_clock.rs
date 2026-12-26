//! Integer child clocks admitted by the authoritative simulation tick.

use crate::SimTick;
use crate::timeline::{RateTimeline, SimulationTimeline};
use bevy::prelude::{Fixed, Reflect, Time};

/// Validate the native scheduling representation of the current simulation
/// tick. Its nanosecond rounding is bookkeeping, not a second seconds
/// coordinate.
pub fn simulation_timestep_seconds(
    fixed: &Time<Fixed>,
    timeline: &SimulationTimeline,
) -> Result<f64, String> {
    let expected = std::time::Duration::from_secs_f64(timeline.secs_per_tick());
    if fixed.timestep() != expected {
        return Err(format!(
            "fixed timestep {:?} does not represent the simulation interval {expected:?}",
            fixed.timestep()
        ));
    }
    Ok(timeline.secs_per_tick())
}

/// A resettable participant timeline whose only advancing input is `SimTick`.
///
/// Call once per master tick, including inactive ticks. Inactive observations
/// reanchor the child without accruing demand. A fresh child starts with the
/// interval ending at its first admitted tick; it never owes earlier history.
/// Each admitted interval takes the master's duration for that interval, so
/// the child's seconds follow live rate changes. When the master adopted
/// another clock's tick ([`SimulationTimeline::adopt_tick`]), the child is
/// frozen across that move and admits the one interval that ends at the
/// observed tick.
#[derive(Debug, Default, Clone, PartialEq, Reflect)]
pub struct TickClock {
    elapsed_ticks: u64,
    last_master_tick: Option<SimTick>,
    rates: RateTimeline,
    tick_adoptions: u64,
}

impl TickClock {
    /// Number of admitted master intervals since this child was reset.
    pub fn elapsed_ticks(&self) -> u64 {
        self.elapsed_ticks
    }

    /// Seconds admitted since this child was reset.
    pub fn elapsed_secs(&self) -> f64 {
        self.rates.seconds_at(self.elapsed_ticks)
    }

    /// Seconds at one of this child's own tick boundaries.
    pub fn seconds_at(&self, tick: u64) -> f64 {
        self.rates.seconds_at(tick)
    }

    /// Observe a master boundary, admitting its interval only when active.
    /// Duplicate or missing active boundaries and overflow leave state intact.
    pub fn observe(
        &mut self,
        master: SimTick,
        active: bool,
        timeline: &SimulationTimeline,
    ) -> Result<(), &'static str> {
        let tick_adoptions = timeline.tick_adoptions();
        let distance = match self.last_master_tick {
            Some(last) if self.tick_adoptions == tick_adoptions => master.wrapping_diff(last),
            _ => 1,
        };
        if distance < 0 {
            return Err("participant master tick moved backwards");
        }
        if active {
            if distance != 1 {
                return Err("participant must admit each master tick exactly once");
            }
            let elapsed_ticks = self
                .elapsed_ticks
                .checked_add(1)
                .ok_or("participant tick range exhausted")?;
            let hz = timeline.rates().interval_hz(master.0);
            if hz.to_bits() != self.rates.hz().to_bits() {
                self.rates
                    .change_rate(self.elapsed_ticks, hz)
                    .map_err(|_| "participant cannot follow the simulation rate")?;
            }
            self.elapsed_ticks = elapsed_ticks;
        }
        self.last_master_tick = Some(master);
        self.tick_adoptions = tick_adoptions;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DEFAULT_SIMULATION_HZ;

    #[test]
    fn integer_child_inherits_master_admission_without_duration_accumulation() {
        let timeline = SimulationTimeline::default();
        assert_eq!(
            simulation_timestep_seconds(&Time::<Fixed>::from_hz(DEFAULT_SIMULATION_HZ), &timeline),
            Ok(1.0 / DEFAULT_SIMULATION_HZ)
        );
        assert!(
            simulation_timestep_seconds(
                &Time::<Fixed>::from_hz(DEFAULT_SIMULATION_HZ * 2.0),
                &timeline
            )
            .is_err()
        );
        let mut clock = TickClock::default();
        for tick in 1..=60_000 {
            clock.observe(SimTick(tick), true, &timeline).unwrap();
        }
        assert_eq!(clock.elapsed_secs(), timeline.seconds_at(SimTick(60_000)));
        assert_eq!(clock.elapsed_secs(), 1000.0);
        clock.observe(SimTick(60_100), false, &timeline).unwrap();
        assert_eq!(clock.elapsed_ticks(), 60_000);
        clock.observe(SimTick(60_101), true, &timeline).unwrap();
        assert_eq!(clock.elapsed_ticks(), 60_001);
        for invalid in [60_101, 60_100, 60_103] {
            let before = clock.clone();
            assert!(clock.observe(SimTick(invalid), true, &timeline).is_err());
            assert_eq!(clock, before);
        }
        clock = TickClock {
            elapsed_ticks: u64::MAX,
            last_master_tick: Some(SimTick(10)),
            rates: RateTimeline::default(),
            tick_adoptions: 0,
        };
        let before = clock.clone();
        assert!(clock.observe(SimTick(11), true, &timeline).is_err());
        assert_eq!(clock, before);
    }

    #[test]
    fn child_is_frozen_across_an_adopted_tick_and_strict_between_adoptions() {
        let mut timeline = SimulationTimeline::default();
        let mut master = SimTick(0);
        let mut clock = TickClock::default();
        for _ in 0..10 {
            master.0 += 1;
            clock.observe(master, true, &timeline).unwrap();
        }
        // Forward: the 490 skipped intervals add no child time.
        timeline.adopt_tick(&mut master, SimTick(500));
        master.0 += 1;
        clock.observe(master, true, &timeline).unwrap();
        assert_eq!(clock.elapsed_ticks(), 11);
        // Backward: the child continues from the adopted tick.
        timeline.adopt_tick(&mut master, SimTick(40));
        master.0 += 1;
        clock.observe(master, true, &timeline).unwrap();
        assert_eq!(clock.elapsed_ticks(), 12);
        // Adopting the tick already held is no move.
        let adoptions = timeline.tick_adoptions();
        timeline.adopt_tick(&mut master, SimTick(41));
        assert_eq!(timeline.tick_adoptions(), adoptions);
        // A jump that was not adopted is still a missed boundary.
        let before = clock.clone();
        assert!(clock.observe(SimTick(43), true, &timeline).is_err());
        assert_eq!(clock, before);
        clock.observe(SimTick(42), true, &timeline).unwrap();
        assert_eq!(clock.elapsed_ticks(), 13);
    }

    #[test]
    fn child_seconds_follow_master_rate_changes_and_skip_inactive_ticks() {
        let mut timeline = SimulationTimeline::default();
        let mut clock = TickClock::default();
        for tick in 1..=60 {
            clock.observe(SimTick(tick), true, &timeline).unwrap();
        }
        timeline.change_rate(SimTick(60), 30.0).unwrap();
        // Inactive master intervals at the new rate add no child time.
        for tick in 61..=70 {
            clock.observe(SimTick(tick), false, &timeline).unwrap();
        }
        for tick in 71..=100 {
            clock.observe(SimTick(tick), true, &timeline).unwrap();
        }
        assert_eq!(clock.elapsed_ticks(), 90);
        assert_eq!(clock.seconds_at(60), 1.0);
        assert_eq!(clock.elapsed_secs(), 2.0);
    }
}
