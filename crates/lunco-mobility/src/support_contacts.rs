//! Per-tick wheel support contacts for presentation consumers.
//!
//! The simulation observes which static support each wheel stands on once per
//! integrated tick and appends a [`WheelSupportTick`] to the bounded
//! [`WheelSupportContacts`] queue. Presentation (vehicle trails) takes the
//! ticks it presents from the queue instead of reading ray hits, contact pairs
//! or body poses. A window on its own thread has a queue of its own, which the
//! simulation's feed fills. Ids are
//! [`GlobalEntityId`]s, so the contract does not carry raw `Entity` values.
//!
//! The queue exists only when a consumer installs it; without one the
//! producer does no work.

use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_core::GlobalEntityId;
use std::collections::VecDeque;

/// Ticks retained before the oldest unread tick is dropped.
pub const WHEEL_SUPPORT_QUEUE_TICKS: usize = 256;

/// One wheel's solved support contact at the end of a tick.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct WheelSupportSample {
    /// The vehicle (mobility root) carrying the wheel.
    pub vehicle: GlobalEntityId,
    /// The wheel.
    pub wheel: GlobalEntityId,
    /// Tire width, metres.
    pub width: f64,
    /// Contact point in the active physics frame.
    pub point: DVec3,
    /// Unit support normal in the active physics frame.
    pub normal: DVec3,
    /// The static support: the terrain when the contact is on a terrain tile,
    /// otherwise the static body.
    pub support: GlobalEntityId,
    /// Whether `support` is a DEM terrain.
    pub terrain: bool,
}

/// Every wheel observed in one tick and the wheels that touched a support.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WheelSupportTick {
    /// The simulation tick the wheels were observed in.
    pub tick: u64,
    /// Every realized wheel with an id, touching or not.
    pub wheels: Vec<GlobalEntityId>,
    /// Supported wheels.
    pub samples: Vec<WheelSupportSample>,
}

/// Bounded, ordered queue of per-tick wheel support observations.
#[derive(Resource, Default)]
pub struct WheelSupportContacts {
    ticks: VecDeque<WheelSupportTick>,
    dropped: u64,
}

impl WheelSupportContacts {
    /// Append one tick. A full queue drops its oldest tick and counts it; it
    /// never blocks the producer.
    pub fn push(&mut self, tick: WheelSupportTick) {
        if self.ticks.len() == WHEEL_SUPPORT_QUEUE_TICKS {
            self.ticks.pop_front();
            self.dropped += 1;
        }
        self.ticks.push_back(tick);
    }

    /// Remove every queued tick in order.
    pub fn drain(&mut self) -> std::collections::vec_deque::Drain<'_, WheelSupportTick> {
        self.ticks.drain(..)
    }

    /// Remove the queued ticks up to and including `tick`, in order. A window
    /// presents a tick after the simulation completed it, so later ticks stay.
    pub fn drain_through(&mut self, tick: u64) -> Vec<WheelSupportTick> {
        let (due, waiting): (Vec<_>, Vec<_>) =
            self.ticks.drain(..).partition(|queued| queued.tick <= tick);
        self.ticks = waiting.into();
        due
    }

    /// Ticks dropped because no consumer drained them in time.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Clear queued ticks on scene teardown.
    pub fn clear(&mut self) {
        self.ticks.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn full_queue_drops_the_oldest_tick_and_counts_it() {
        let mut queue = WheelSupportContacts::default();
        for index in 0..=WHEEL_SUPPORT_QUEUE_TICKS {
            queue.push(WheelSupportTick {
                wheels: vec![GlobalEntityId::from_raw(index as u64 + 1)],
                ..default()
            });
        }
        assert_eq!(queue.dropped(), 1);
        let ticks: Vec<_> = queue.drain().collect();
        assert_eq!(ticks.len(), WHEEL_SUPPORT_QUEUE_TICKS);
        assert_eq!(ticks[0].wheels[0], GlobalEntityId::from_raw(2));
        assert!(queue.drain().next().is_none());
    }

    #[test]
    fn a_later_tick_waits_until_it_is_presented() {
        let mut queue = WheelSupportContacts::default();
        for tick in 5..8 {
            queue.push(WheelSupportTick { tick, ..default() });
        }
        let ticks = |due: Vec<WheelSupportTick>| due.iter().map(|t| t.tick).collect::<Vec<_>>();
        assert!(queue.drain_through(4).is_empty());
        assert_eq!(ticks(queue.drain_through(6)), [5, 6]);
        assert_eq!(ticks(queue.drain_through(7)), [7]);
    }
}
