//! The simulation step rate: how many fixed ticks make one simulated second.
//!
//! A scene authors its rate with the standard `physxScene:timeStepsPerSecond`
//! on its `PhysicsScene`; omitted, it is [`DEFAULT_STEPS_PER_SECOND`]. The time
//! owner selects the rate once per scene, at the same boundary that anchors the
//! mission clock, and sets Bevy's fixed timestep from it. Every consumer converts
//! ticks and seconds through this resource; none keeps its own copy of the rate.
//!
//! [`SimTick`] is continuous for the whole application, so the seconds lattice
//! is piecewise: a selection records the tick and seconds at which the new rate
//! starts, and seconds before that origin keep the value the previous rate gave.

use crate::SimTick;
use bevy::prelude::{Reflect, ReflectResource, Resource};
use std::time::Duration;

/// Step rate of a scene that authors none, in fixed ticks per simulated second.
pub const DEFAULT_STEPS_PER_SECOND: u32 = 60;

/// Highest admitted step rate, in fixed ticks per simulated second.
pub const MAX_STEPS_PER_SECOND: u32 = 10_000;

/// Tolerance for a duration that must be a whole number of ticks, in seconds.
const TICK_MULTIPLE_EPS_S: f64 = 1e-9;

/// The active simulation step rate and the origin of its seconds lattice.
#[derive(Resource, Debug, Clone, Copy, PartialEq, Reflect)]
#[reflect(Resource)]
pub struct SimulationRate {
    steps_per_second: u32,
    origin_tick: u64,
    origin_seconds: f64,
    origin_fixed_elapsed: Duration,
}

impl Default for SimulationRate {
    fn default() -> Self {
        Self {
            steps_per_second: DEFAULT_STEPS_PER_SECOND,
            origin_tick: 0,
            origin_seconds: 0.0,
            origin_fixed_elapsed: Duration::ZERO,
        }
    }
}

impl SimulationRate {
    /// Validate an authored step rate.
    pub fn validate(steps_per_second: u32) -> Result<u32, String> {
        if (1..=MAX_STEPS_PER_SECOND).contains(&steps_per_second) {
            Ok(steps_per_second)
        } else {
            Err(format!(
                "simulation step rate {steps_per_second} is outside 1..={MAX_STEPS_PER_SECOND} steps per second"
            ))
        }
    }

    /// A rate whose lattice starts at tick zero, for hosts and tests that do
    /// not change it.
    pub fn fixed(steps_per_second: u32) -> Result<Self, String> {
        Ok(Self {
            steps_per_second: Self::validate(steps_per_second)?,
            ..Self::default()
        })
    }

    /// Switch to `steps_per_second` from the completed tick `at`. Seconds up to
    /// `at` keep the value the previous rate gave them.
    pub fn select(&mut self, steps_per_second: u32, at: SimTick) -> Result<(), String> {
        let steps_per_second = Self::validate(steps_per_second)?;
        let origin_seconds = self.seconds(at);
        let origin_fixed_elapsed = self.fixed_elapsed(at);
        *self = Self {
            steps_per_second,
            origin_tick: at.0,
            origin_seconds,
            origin_fixed_elapsed,
        };
        Ok(())
    }

    /// Fixed ticks per simulated second.
    pub fn steps_per_second(&self) -> u32 {
        self.steps_per_second
    }

    /// The step rate in hertz.
    pub fn hz(&self) -> f64 {
        f64::from(self.steps_per_second)
    }

    /// Seconds of one tick: the logical quantum of every simulation clock.
    pub fn tick_seconds(&self) -> f64 {
        1.0 / self.hz()
    }

    /// Bevy's fixed timestep for this rate. Its nanosecond rounding is
    /// scheduler bookkeeping; clocks use [`Self::tick_seconds`].
    pub fn timestep(&self) -> Duration {
        Duration::from_secs_f64(self.tick_seconds())
    }

    /// Seconds spanned by `ticks` ticks at this rate.
    pub fn span_seconds(&self, ticks: i64) -> f64 {
        ticks as f64 / self.hz()
    }

    /// Seconds at the boundary `tick` on the application's lattice.
    pub fn seconds(&self, tick: SimTick) -> f64 {
        self.origin_seconds + self.span_seconds(tick.wrapping_diff(SimTick(self.origin_tick)))
    }

    /// `Time<Fixed>::elapsed()` at the boundary `tick`: the sum of the
    /// nanosecond-rounded timesteps Bevy accumulated. Diagnostics compare the
    /// fixed clock against it exactly.
    pub fn fixed_elapsed(&self, tick: SimTick) -> Duration {
        let ticks = tick.0.saturating_sub(self.origin_tick);
        self.origin_fixed_elapsed
            + Duration::from_nanos(
                (self.timestep().as_nanos() * u128::from(ticks)).min(u128::from(u64::MAX)) as u64,
            )
    }

    /// Signed seconds from `origin` to `tick` at this rate.
    pub fn seconds_since(&self, tick: SimTick, origin: SimTick) -> f64 {
        self.span_seconds(tick.wrapping_diff(origin))
    }

    /// The whole number of ticks that `seconds` spans, or an error when it is
    /// not positive, finite and a multiple of the tick.
    pub fn whole_ticks(&self, seconds: f64) -> Result<u64, String> {
        let ticks = (seconds * self.hz()).round();
        if !seconds.is_finite()
            || ticks < 1.0
            || (ticks * self.tick_seconds() - seconds).abs() > TICK_MULTIPLE_EPS_S
        {
            return Err(format!(
                "{seconds:?} s is not a positive whole number of {:.9} s simulation ticks ({} steps per second)",
                self.tick_seconds(),
                self.steps_per_second
            ));
        }
        Ok(ticks as u64)
    }

    /// Validate that Bevy's fixed timestep represents this rate's tick.
    pub fn check_timestep(&self, timestep: Duration) -> Result<f64, String> {
        if timestep != self.timestep() {
            return Err(format!(
                "fixed timestep {timestep:?} does not represent the {} steps per second simulation tick {:?}",
                self.steps_per_second,
                self.timestep()
            ));
        }
        Ok(self.tick_seconds())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_keeps_earlier_seconds_and_changes_the_quantum() {
        let mut rate = SimulationRate::default();
        assert_eq!(rate.seconds(SimTick(120)), 2.0);
        let elapsed_at_selection = rate.fixed_elapsed(SimTick(120));
        assert_eq!(elapsed_at_selection, rate.timestep() * 120);
        rate.select(1000, SimTick(120)).unwrap();
        assert_eq!(
            rate.fixed_elapsed(SimTick(1120)),
            elapsed_at_selection + Duration::from_secs(1)
        );
        assert_eq!(rate.seconds(SimTick(120)), 2.0);
        assert_eq!(rate.seconds(SimTick(1120)), 3.0);
        assert_eq!(rate.tick_seconds(), 0.001);
        assert_eq!(rate.seconds_since(SimTick(1120), SimTick(120)), 1.0);
        assert_eq!(rate.whole_ticks(0.05), Ok(50));
        assert!(rate.whole_ticks(0.0005).is_err());
        assert!(rate.whole_ticks(f64::NAN).is_err());
        assert_eq!(rate.check_timestep(Duration::from_millis(1)), Ok(0.001));
        assert!(
            rate.check_timestep(Duration::from_secs_f64(1.0 / 60.0))
                .is_err()
        );
        for invalid in [0, MAX_STEPS_PER_SECOND + 1] {
            assert!(rate.select(invalid, SimTick(2000)).is_err());
        }
        assert_eq!(
            rate.steps_per_second(),
            1000,
            "a rejected rate changes nothing"
        );
    }
}
