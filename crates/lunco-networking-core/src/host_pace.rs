//! A client keeps the pace its host achieves.
//!
//! The session transport names the rate the host was asked for. A host that
//! cannot reach it steps more slowly, and a client stepping at the requested
//! rate would simulate its own vehicle further than the host does and be
//! pulled back when the difference shows. The host therefore reports how far
//! its simulation is and the rate it achieves ([`HostPace::observe`]), and the
//! client steps at a rate ([`lunco_time::HostPacedRate`]) that keeps the
//! distance between both simulation times as it was when they first ran
//! together.

use bevy::prelude::*;

/// Reports whose least-delayed arrival stands for the host's present time
/// (half a second at [`REPORT_PERIOD_SECS`]), so one late packet slows nothing.
const REPORT_WINDOW: usize = 5;
/// Seconds of real time between two reports of a running host.
pub const REPORT_PERIOD_SECS: f64 = 0.1;
/// Time over which the client makes up a difference to the host. Longer than
/// the report window, whose delay would otherwise make the pace swing.
const CORRECTION_SECS: f64 = 1.5;
/// Difference (seconds of simulated time) left alone: the jitter of a link and
/// the length of a step.
const TOLERANCE_SECS: f64 = 0.03;
/// A host reaching this share of the requested rate keeps up with it; the
/// measured rate of a healthy host varies by less.
pub const KEEPS_UP: f64 = 0.95;
/// Slowest pace, as a share of the requested rate. A stalled host is waited
/// for without the client standing still.
const SLOWEST: f64 = 0.1;
/// Fastest pace, as a share of the requested rate, for a client behind its host.
const FASTEST: f64 = 1.1;
/// A client further behind its host than this does not run after it: it was
/// busy, for example loading, and keeps the new distance.
const BEHIND_LIMIT_SECS: f64 = 1.0;

/// Client: where the host's simulation is relative to this one.
#[derive(Resource, Clone, Debug, Default)]
pub struct HostPace {
    /// Host minus local simulation time at the latest arrivals, as a ring.
    offsets: [f64; REPORT_WINDOW],
    arrivals: usize,
    /// The offset to keep; set by the first full window.
    reference: Option<f64>,
    /// Freshest host time reported.
    newest: f64,
    /// The requested rate the offsets were measured at.
    requested: f64,
}

impl HostPace {
    /// Take a report that the host has simulated `host_secs` and achieves
    /// `achieved` (simulated per real second, `None` while unmeasured) of the
    /// `requested` rate. `now` is this peer's simulation time. Returns the
    /// rate this peer steps at, `None` for the requested one.
    pub fn observe(
        &mut self,
        host_secs: f64,
        achieved: Option<f64>,
        requested: f64,
        now: f64,
    ) -> Option<f64> {
        if !host_secs.is_finite() || !now.is_finite() || !(requested > 0.0) {
            return None;
        }
        // The packet's travel time is another span of simulated time at another
        // rate, so the distance to keep is measured again.
        if requested != self.requested || (self.arrivals > 0 && host_secs < self.newest - 1.0) {
            *self = Self {
                requested,
                ..Self::default()
            };
        }
        self.newest = self.newest.max(host_secs);
        self.offsets[self.arrivals % REPORT_WINDOW] = host_secs - now;
        self.arrivals += 1;
        if self.arrivals < REPORT_WINDOW {
            return None;
        }
        let offset = self
            .offsets
            .iter()
            .copied()
            .fold(f64::NEG_INFINITY, f64::max);
        let behind = offset - *self.reference.get_or_insert(offset);
        if behind > BEHIND_LIMIT_SECS {
            self.reference = Some(offset);
            return None;
        }
        let host_rate = achieved
            .filter(|rate| rate.is_finite() && *rate < requested * KEEPS_UP)
            .unwrap_or(requested);
        if host_rate == requested && behind.abs() <= TOLERANCE_SECS {
            return None;
        }
        Some(
            (host_rate + behind / CORRECTION_SECS * requested)
                .clamp(requested * SLOWEST, requested * FASTEST),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Run a host whose real speed is `host_speed(t)` and a client that steps at
    /// the pace it is given; the client's lead over its starting distance.
    fn leads(seconds: f64, requested: f64, host_speed: impl Fn(f64) -> f64) -> Vec<f64> {
        let dt = 0.01;
        let (mut host, mut client, mut speed) = (100.0, 0.0, requested);
        let mut pace = HostPace::default();
        let mut measured = std::collections::VecDeque::new();
        let mut leads = Vec::new();
        for step in 0..(seconds / dt) as usize {
            let t = step as f64 * dt;
            host += host_speed(t) * dt;
            client += speed * dt;
            // The host measures its rate over the last second.
            measured.push_back(host);
            if measured.len() > 100 {
                measured.pop_front();
            }
            if step % 10 == 0 {
                let achieved = (measured.len() == 100).then(|| (host - measured[0]) / (99.0 * dt));
                speed = pace
                    .observe(host, achieved, requested, client)
                    .unwrap_or(requested);
            }
            leads.push(client - (host - 100.0));
        }
        leads
    }

    #[test]
    fn a_client_does_not_run_ahead_of_a_host_at_half_speed() {
        let leads = leads(30.0, 1.0, |t| if t < 5.0 { 1.0 } else { 0.4 });
        let worst = leads.iter().copied().fold(0.0, f64::max);
        let settled = leads[2000..]
            .iter()
            .map(|lead| lead.abs())
            .fold(0.0, f64::max);
        assert!(worst < 0.6, "the client ran {worst} s ahead");
        assert!(settled < 0.05, "the client stays {settled} s off");
    }

    #[test]
    fn a_client_returns_to_the_full_rate_with_its_host() {
        let leads = leads(
            60.0,
            1.0,
            |t| {
                if (5.0..15.0).contains(&t) { 0.4 } else { 1.0 }
            },
        );
        let end = leads.last().unwrap();
        assert!(end.abs() < 0.05, "the client ends {end} s off");
    }

    #[test]
    fn a_host_that_keeps_up_leaves_the_client_at_the_requested_rate() {
        let mut pace = HostPace::default();
        for report in 0..200 {
            let t = report as f64 * REPORT_PERIOD_SECS;
            // Every third packet is late by 20 ms.
            let late = if report % 3 == 0 { 0.02 } else { 0.0 };
            assert_eq!(
                pace.observe(50.0 + 2.0 * t, Some(1.98), 2.0, 2.0 * (t + late)),
                None
            );
        }
    }

    #[test]
    fn a_client_that_was_busy_keeps_its_new_distance() {
        let mut pace = HostPace::default();
        for report in 0..10 {
            pace.observe(report as f64 * 0.1, Some(1.0), 1.0, report as f64 * 0.1);
        }
        assert_eq!(pace.observe(6.0, Some(1.0), 1.0, 1.0), None);
        assert_eq!(pace.observe(6.1, Some(1.0), 1.0, 1.1), None);
    }
}
