//! How a wheel body turns about its axle on the host, for the clients that
//! follow it.
//!
//! The host does not replicate a wheel body: a client places it on the link
//! that carries it. Its turning cannot be derived there, because a wheel that
//! slips, spins free in the air or is held by its motor does not roll with the
//! ground. The host therefore sends one number per wheel: its rate about the
//! axle relative to its carrier ([`relative_rate`]). A scalar about a
//! body-fixed axle needs no reference frame.

use std::collections::{HashMap, VecDeque};

use avian3d::prelude::RigidBody;
use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_core_session::{NetworkRole, OwnedLocally, ReplicatedWheelSpin, WheelAxle};

use crate::prediction::ProxyPlaybackClock;

/// Reports kept per wheel, as many as the pose buffers keep.
const MAX_SAMPLES: usize = 16;

/// Longest time (s) between two reports over which a change of rate counts as
/// the wheel's present angular acceleration.
const ACCELERATION_WINDOW: f64 = 0.15;

/// Angular acceleration (rad/s²) above which a change of rate is an impact and
/// not a motion that continues.
const STEADY_ACCELERATION_MAX: f64 = 30.0;

/// Rate (rad/s) at which a wheel turns about `axle` relative to its carrier,
/// from both bodies' angular velocities. All vectors are in one frame.
pub fn relative_rate(axle: DVec3, wheel: DVec3, carrier: DVec3) -> f64 {
    (wheel - carrier).dot(axle)
}

/// Client-only: the rates the host reported, per wheel gid, as
/// `(host time in seconds, rate in rad/s)`, oldest first.
#[derive(Resource, Default)]
pub struct WheelSpinBuffers(HashMap<u64, VecDeque<(f64, f64)>>);

impl WheelSpinBuffers {
    /// Take a report the host made at `host_secs`. The channel does not keep
    /// order, so a report that is not newer than the last one is dropped.
    pub fn report(&mut self, gid: u64, host_secs: f64, rate: f64) {
        if !rate.is_finite() {
            warn_once!("[net] the host reported a non-finite wheel rate for gid {gid}; dropped");
            return;
        }
        let samples = self.0.entry(gid).or_default();
        if samples.back().is_some_and(|(last, _)| host_secs <= *last) {
            return;
        }
        samples.push_back((host_secs, rate));
        if samples.len() > MAX_SAMPLES {
            samples.pop_front();
        }
    }

    /// The rate in force at `host_secs`: that of the last report up to then. A
    /// rate that does not change is not sent again, so the time between two
    /// reports is not a ramp.
    fn at(&self, gid: u64, host_secs: f64) -> Option<f64> {
        let samples = self.0.get(&gid)?;
        samples
            .iter()
            .rev()
            .find(|(at, _)| *at <= host_secs)
            .or_else(|| samples.front())
            .map(|(_, rate)| *rate)
    }

    /// The rate the host will have at `host_secs`, at most `limit` seconds
    /// after its newest report: that report, continued with the change since
    /// the one before. Without `host_secs`, the newest report as sent.
    pub(crate) fn ahead(&self, gid: u64, host_secs: Option<f64>, limit: f64) -> Option<f64> {
        let mut newest = self.0.get(&gid)?.iter().rev();
        let (at, rate) = *newest.next()?;
        // A wheel that stands still was reported once and stays so.
        let (Some(host_secs), Some((before, earlier)), true) =
            (host_secs, newest.next(), rate != 0.0)
        else {
            return Some(rate);
        };
        let between = at - before;
        let acceleration = (rate - earlier) / between;
        if between > ACCELERATION_WINDOW || acceleration.abs() > STEADY_ACCELERATION_MAX {
            return Some(rate);
        }
        Some(rate + acceleration * (host_secs - at).clamp(0.0, limit))
    }

    pub(crate) fn clear(&mut self) {
        self.0.clear();
    }

    pub(crate) fn forget(&mut self, gid: u64) {
        self.0.remove(&gid);
    }
}

/// Client: give each followed wheel the rate the host had at the displayed
/// time. With the host gone the vehicle is frozen, so its wheels stand still.
pub(crate) fn show_replicated_wheel_spin(
    role: Res<NetworkRole>,
    status: Res<lunco_core_session::NetStatus>,
    clock: Res<ProxyPlaybackClock>,
    buffers: Res<WheelSpinBuffers>,
    mut wheels: Query<
        (
            Entity,
            &lunco_core::GlobalEntityId,
            Option<&mut ReplicatedWheelSpin>,
        ),
        (With<WheelAxle>, With<RigidBody>, Without<OwnedLocally>),
    >,
    mut commands: Commands,
) {
    if *role != NetworkRole::Client {
        return;
    }
    if !clock.init {
        return;
    }
    for (wheel, gid, spin) in &mut wheels {
        let Some(rate) = buffers.at(gid.get(), clock.t) else {
            continue;
        };
        let shown = ReplicatedWheelSpin {
            rate: if status.connected { rate } else { 0.0 },
        };
        match spin {
            Some(mut spin) => {
                spin.set_if_neq(shown);
            }
            None => {
                commands.entity(wheel).try_insert(shown);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_rate_is_the_turning_about_the_axle_alone() {
        // The carrier yaws at 0.5 rad/s and the wheel yaws with it.
        let carrier = DVec3::Y * 0.5;
        let wheel = carrier + DVec3::X * -3.0;
        assert_eq!(relative_rate(DVec3::X, wheel, carrier), -3.0);
        assert_eq!(relative_rate(DVec3::NEG_X, wheel, carrier), 3.0);
    }

    #[test]
    fn a_displayed_rate_holds_until_the_next_report() {
        let mut spins = WheelSpinBuffers::default();
        spins.report(1, 1.0, 0.0);
        spins.report(1, 3.0, 4.0);
        // Late and non-finite reports change nothing.
        spins.report(1, 2.0, 9.0);
        spins.report(1, 4.0, f64::NAN);
        assert_eq!(spins.at(1, 2.9), Some(0.0));
        assert_eq!(spins.at(1, 3.0), Some(4.0));
        assert_eq!(spins.at(1, 9.0), Some(4.0));
        assert_eq!(spins.at(2, 3.0), None);
    }

    #[test]
    fn a_seated_rate_continues_a_steady_change_only() {
        let mut spins = WheelSpinBuffers::default();
        spins.report(1, 1.00, 2.0);
        spins.report(1, 1.05, 2.5);
        let near = |rate: Option<f64>, expected: f64| {
            assert!((rate.unwrap() - expected).abs() < 1e-9, "{rate:?}");
        };
        near(spins.ahead(1, Some(1.15), 0.25), 3.5);
        near(spins.ahead(1, Some(9.0), 0.25), 5.0);
        near(spins.ahead(1, None, 0.25), 2.5);
        // An impact does not continue, and neither does a wheel that stopped.
        spins.report(1, 1.10, 9.0);
        near(spins.ahead(1, Some(1.2), 0.25), 9.0);
        spins.report(1, 1.15, 0.0);
        near(spins.ahead(1, Some(1.2), 0.25), 0.0);
    }
}
