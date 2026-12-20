//! Chart feeds: a presentation consumer asks for the recent history of a
//! signal, and the application's signal reader publishes it decimated.
//!
//! A runtime UI chart declares series (prim path and signal path) and a time
//! window in its manifest. It cannot read the signal registry, so it records
//! one [`ChartSeriesRequest`] per series in [`ChartFeeds`]. The feeder resolves
//! the prim in the active scene, takes the signal's history off the UI thread,
//! keeps the last `window_s` seconds and reduces it to at most
//! [`CHART_MAX_POINTS`] points that keep each bucket's extremes. A non-finite
//! sample is kept as a NaN point: a gap the chart does not bridge. A request it
//! cannot satisfy is recorded in [`ChartFeeds::missing`] with the reason.
//!
//! Charts can also mark named telemetry events: the feeder records the
//! simulation time of each requested event name in [`ChartFeeds::markers`].

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::sync::Arc;

use bevy::prelude::*;

/// Most points one series carries to a chart.
pub const CHART_MAX_POINTS: usize = 256;
/// Most marker times kept per event name.
pub const CHART_MAX_MARKERS: usize = 64;

/// One signal history to publish.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChartSeriesRequest {
    /// USD prim path of the entity that owns the signal.
    pub prim: String,
    /// Signal path, as `ListTelemetryChannels` names it.
    pub signal: String,
}

/// A published series: `(time, value)` in seconds of simulation time, oldest
/// first. A NaN value is a gap.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartSeries {
    pub unit: Option<String>,
    pub points: Arc<[(f64, f64)]>,
}

/// Requested chart series, their published data and the ones that are missing.
#[derive(Resource, Debug, Default)]
pub struct ChartFeeds {
    /// Each requested series with the longest window asked for it.
    requests: BTreeMap<ChartSeriesRequest, f64>,
    /// Requested marker event names.
    marker_names: BTreeSet<String>,
    revision: u64,
    /// The latest data of every series that could be read.
    pub series: BTreeMap<ChartSeriesRequest, ChartSeries>,
    /// Requests whose prim or signal does not exist, with the reason.
    pub missing: BTreeMap<ChartSeriesRequest, String>,
    /// Simulation times of the requested events, oldest first.
    pub markers: BTreeMap<String, VecDeque<f64>>,
    /// Advances whenever `series`, `missing` or `markers` change.
    pub data_revision: u64,
}

impl ChartFeeds {
    /// Replace the requests. Returns whether they changed.
    pub fn set_requests(
        &mut self,
        requests: BTreeMap<ChartSeriesRequest, f64>,
        marker_names: BTreeSet<String>,
    ) -> bool {
        if self.requests == requests && self.marker_names == marker_names {
            return false;
        }
        self.series
            .retain(|request, _| requests.contains_key(request));
        self.missing
            .retain(|request, _| requests.contains_key(request));
        self.markers.retain(|name, _| marker_names.contains(name));
        self.requests = requests;
        self.marker_names = marker_names;
        self.revision = self.revision.wrapping_add(1);
        self.data_revision = self.data_revision.wrapping_add(1);
        true
    }

    pub fn requests(&self) -> &BTreeMap<ChartSeriesRequest, f64> {
        &self.requests
    }

    pub fn marker_names(&self) -> &BTreeSet<String> {
        &self.marker_names
    }

    pub fn wants_marker(&self, name: &str) -> bool {
        self.marker_names.contains(name)
    }

    /// Advances when the requests change.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Record one requested event at `time`.
    pub fn record_marker(&mut self, name: &str, time: f64) {
        if !self.marker_names.contains(name) || !time.is_finite() {
            return;
        }
        let times = self.markers.entry(name.to_owned()).or_default();
        if times.len() == CHART_MAX_MARKERS {
            times.pop_front();
        }
        times.push_back(time);
        self.data_revision = self.data_revision.wrapping_add(1);
    }

    /// Forget every published value, for a new scene.
    pub fn clear_data(&mut self) {
        self.series.clear();
        self.missing.clear();
        self.markers.clear();
        self.data_revision = self.data_revision.wrapping_add(1);
    }
}

/// Keep the samples of the last `window` seconds before the newest one and
/// reduce them to at most [`CHART_MAX_POINTS`] points: each of
/// `CHART_MAX_POINTS / 2` equal time buckets keeps its lowest and highest
/// sample in time order. A non-finite sample becomes a NaN gap point.
pub fn decimate_chart_samples(samples: &[(f64, f64)], window: f64) -> Vec<(f64, f64)> {
    let Some(&(end, _)) = samples.last() else {
        return Vec::new();
    };
    let start = end - window;
    let first = samples.partition_point(|(time, _)| *time < start);
    let visible = &samples[first..];
    if visible.len() <= CHART_MAX_POINTS {
        return visible
            .iter()
            .map(|&(time, value)| (time, if value.is_finite() { value } else { f64::NAN }))
            .collect();
    }
    let buckets = CHART_MAX_POINTS / 2;
    let width = window / buckets as f64;
    let mut points = Vec::with_capacity(CHART_MAX_POINTS);
    let mut index = 0;
    for bucket in 0..buckets {
        let bucket_end = if bucket + 1 == buckets {
            f64::INFINITY
        } else {
            start + width * (bucket + 1) as f64
        };
        let mut low: Option<(f64, f64)> = None;
        let mut high: Option<(f64, f64)> = None;
        let mut gap: Option<f64> = None;
        while index < visible.len() && visible[index].0 < bucket_end {
            let (time, value) = visible[index];
            index += 1;
            if !value.is_finite() {
                gap.get_or_insert(time);
                continue;
            }
            if low.is_none_or(|(_, v)| value < v) {
                low = Some((time, value));
            }
            if high.is_none_or(|(_, v)| value > v) {
                high = Some((time, value));
            }
        }
        let mut kept: Vec<(f64, f64)> = [low, high].into_iter().flatten().collect();
        kept.dedup_by(|a, b| a.0 == b.0);
        if let Some(time) = gap {
            kept.push((time, f64::NAN));
        }
        kept.sort_by(|a, b| a.0.total_cmp(&b.0));
        points.extend(kept.into_iter().take(CHART_MAX_POINTS - points.len()));
    }
    points
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_histories_pass_through_and_keep_gaps() {
        let samples = [(0.0, 1.0), (1.0, f64::NAN), (2.0, 3.0), (3.0, 4.0)];
        let points = decimate_chart_samples(&samples, 2.5);
        assert_eq!(
            points.len(),
            3,
            "the window starts 2.5 s before the newest sample"
        );
        assert!(points[0].1.is_nan(), "a non-finite sample stays a gap");
        assert_eq!(points[2], (3.0, 4.0));
    }

    #[test]
    fn long_histories_keep_each_bucket_extremes_within_the_limit() {
        let samples: Vec<(f64, f64)> = (0..10_000)
            .map(|i| {
                let time = i as f64 * 0.01;
                (time, if i == 5_000 { 9.0 } else { (time).sin() })
            })
            .collect();
        let points = decimate_chart_samples(&samples, 100.0);
        assert!(points.len() <= CHART_MAX_POINTS);
        assert!(
            points.iter().any(|&(_, value)| value == 9.0),
            "a spike survives"
        );
        assert!(
            points.windows(2).all(|pair| pair[0].0 <= pair[1].0),
            "time order"
        );
    }

    #[test]
    fn markers_are_kept_only_when_requested_and_bounded() {
        let mut feeds = ChartFeeds::default();
        feeds.set_requests(BTreeMap::new(), BTreeSet::from(["IRRIGATE".to_owned()]));
        feeds.record_marker("OTHER", 1.0);
        for i in 0..(CHART_MAX_MARKERS + 3) {
            feeds.record_marker("IRRIGATE", i as f64);
        }
        assert!(!feeds.markers.contains_key("OTHER"));
        assert_eq!(feeds.markers["IRRIGATE"].len(), CHART_MAX_MARKERS);
        assert_eq!(feeds.markers["IRRIGATE"][0], 3.0);
    }
}
