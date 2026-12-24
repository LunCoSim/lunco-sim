//! Chart feeds: a presentation consumer asks for the recent history of a
//! signal, and the application's signal reader publishes it decimated.
//!
//! A runtime UI chart declares series (prim path and signal path) and a time
//! window in its manifest, and a guided HUD card gets them from its script.
//! Neither can read the signal registry, so each consumer records
//! one [`ChartSeriesRequest`] per series in [`ChartFeeds`]. The feeder resolves
//! the prim in the active scene, takes the signal's history off the UI thread,
//! keeps the requested [`ChartSpan`] and reduces it to at most
//! [`CHART_MAX_POINTS`] points that keep each bucket's extremes. A chart that is
//! zoomed asks for its own span, so its points have the detail of that span. A non-finite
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

/// The stretch of simulation time a chart shows, in whole microseconds so that
/// it can be a key.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChartSpan {
    window_us: u64,
    end_us: Option<i64>,
}

impl ChartSpan {
    /// The last `window` seconds before `end`, or before the newest sample.
    pub fn new(window: f64, end: Option<f64>) -> Self {
        Self {
            window_us: (window * 1e6).round() as u64,
            end_us: end.map(|end| (end * 1e6).round() as i64),
        }
    }

    /// Everything that was recorded.
    pub const WHOLE: Self = Self {
        window_us: u64::MAX,
        end_us: None,
    };

    pub fn window(self) -> f64 {
        self.window_us as f64 / 1e6
    }

    pub fn end(self) -> Option<f64> {
        self.end_us.map(|end| end as f64 / 1e6)
    }
}

/// One signal history to publish.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ChartSeriesRequest {
    /// USD prim path of the entity that owns the signal.
    pub prim: String,
    /// Signal path, as `ListTelemetryChannels` names it.
    pub signal: String,
    /// The prim and signal along the horizontal axis; time when omitted.
    pub x: Option<(String, String)>,
    pub span: ChartSpan,
}

/// A published series: `(time, value)` in seconds of simulation time, oldest
/// first, or `(x value, value)` when the request names an `x`. A NaN value is a gap. The samples next to the requested span are
/// included, so a line reaches both of its edges.
#[derive(Clone, Debug, PartialEq)]
pub struct ChartSeries {
    pub unit: Option<String>,
    /// Times of the oldest and the newest sample recorded.
    pub history: (f64, f64),
    pub points: Arc<[(f64, f64)]>,
}

/// Requested chart series, their published data and the ones that are missing.
#[derive(Resource, Debug, Default)]
pub struct ChartFeeds {
    /// What each consumer asks for; `requests` and `marker_names` are the
    /// union.
    asked: BTreeMap<&'static str, (BTreeSet<ChartSeriesRequest>, BTreeSet<String>)>,
    requests: BTreeSet<ChartSeriesRequest>,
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
    /// Replace the requests of one `consumer`; the others keep theirs. Returns
    /// whether the requests of all consumers together changed.
    pub fn set_requests(
        &mut self,
        consumer: &'static str,
        requests: BTreeSet<ChartSeriesRequest>,
        marker_names: BTreeSet<String>,
    ) -> bool {
        self.asked.insert(consumer, (requests, marker_names));
        let requests: BTreeSet<_> = self.asked.values().flat_map(|a| &a.0).cloned().collect();
        let marker_names: BTreeSet<_> = self.asked.values().flat_map(|a| &a.1).cloned().collect();
        if self.requests == requests && self.marker_names == marker_names {
            return false;
        }
        self.series.retain(|request, _| requests.contains(request));
        self.missing.retain(|request, _| requests.contains(request));
        self.markers.retain(|name, _| marker_names.contains(name));
        self.requests = requests;
        self.marker_names = marker_names;
        self.revision = self.revision.wrapping_add(1);
        self.data_revision = self.data_revision.wrapping_add(1);
        true
    }

    /// The requests of one `consumer`.
    pub fn requests_of(&self, consumer: &str) -> &BTreeSet<ChartSeriesRequest> {
        static NONE: BTreeSet<ChartSeriesRequest> = BTreeSet::new();
        self.asked.get(consumer).map_or(&NONE, |asked| &asked.0)
    }

    pub fn requests(&self) -> &BTreeSet<ChartSeriesRequest> {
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

    /// Replace what is known of the requests that `mine` accepts. Results
    /// nobody asks for any more are dropped.
    pub fn publish(
        &mut self,
        mine: impl Fn(&ChartSeriesRequest) -> bool,
        result: BTreeMap<ChartSeriesRequest, Result<Option<ChartSeries>, String>>,
    ) {
        let mut series = self.series.clone();
        let mut missing = self.missing.clone();
        series.retain(|request, _| !mine(request));
        missing.retain(|request, _| !mine(request));
        for (request, outcome) in result {
            if !self.requests.contains(&request) {
                continue;
            }
            match outcome {
                Ok(Some(data)) => {
                    series.insert(request, data);
                }
                Ok(None) => {}
                Err(reason) => {
                    missing.insert(request, reason);
                }
            }
        }
        if self.series != series || self.missing != missing {
            self.series = series;
            self.missing = missing;
            self.data_revision = self.data_revision.wrapping_add(1);
        }
    }

    /// Forget every published value, for a new scene.
    pub fn clear_data(&mut self) {
        self.series.clear();
        self.missing.clear();
        self.markers.clear();
        self.data_revision = self.data_revision.wrapping_add(1);
    }
}

/// Keep the samples of `span` with the one next to it on each side, and reduce
/// them to at most [`CHART_MAX_POINTS`] points: each of equal time buckets keeps
/// its lowest and highest sample in time order. A non-finite sample becomes a
/// NaN gap point.
pub fn decimate_chart_samples(samples: &[(f64, f64)], span: ChartSpan) -> Vec<(f64, f64)> {
    let Some(&(newest, _)) = samples.last() else {
        return Vec::new();
    };
    let end = span.end().unwrap_or(newest);
    let start = (end - span.window()).max(samples[0].0);
    let first = samples.partition_point(|(time, _)| *time < start);
    let last = samples.partition_point(|(time, _)| *time <= end).max(first);
    let point =
        |&(time, value): &(f64, f64)| (time, if value.is_finite() { value } else { f64::NAN });
    let before = samples[..first].last().map(point);
    let after = samples.get(last).map(point);
    let inside = reduce(
        &samples[first..last],
        start,
        (end - start).max(f64::MIN_POSITIVE),
        CHART_MAX_POINTS - 2,
    );
    before.into_iter().chain(inside).chain(after).collect()
}

/// Pair the samples of `span` with the newest `x` sample at or before each,
/// and keep at most [`CHART_MAX_POINTS`] of the pairs, evenly spread.
pub fn pair_chart_samples(
    xs: &[(f64, f64)],
    samples: &[(f64, f64)],
    span: ChartSpan,
) -> Vec<(f64, f64)> {
    let Some(&(newest, _)) = samples.last() else {
        return Vec::new();
    };
    let end = span.end().unwrap_or(newest);
    let start = end - span.window();
    let mut next = 0;
    let pairs: Vec<(f64, f64)> = samples
        .iter()
        .filter(|(time, _)| *time >= start && *time <= end)
        .filter_map(|(time, value)| {
            while xs.get(next).is_some_and(|(at, _)| at <= time) {
                next += 1;
            }
            let (_, x) = xs[..next].last()?;
            let whole = x.is_finite() && value.is_finite();
            Some((*x, if whole { *value } else { f64::NAN }))
        })
        .collect();
    if pairs.len() <= CHART_MAX_POINTS {
        return pairs;
    }
    let last = (pairs.len() - 1) as f64;
    (0..CHART_MAX_POINTS)
        .map(|index| {
            let at = index as f64 / (CHART_MAX_POINTS - 1) as f64 * last;
            pairs[at.round() as usize]
        })
        .collect()
}

fn reduce(visible: &[(f64, f64)], start: f64, window: f64, most: usize) -> Vec<(f64, f64)> {
    if visible.len() <= most {
        return visible
            .iter()
            .map(|&(time, value)| (time, if value.is_finite() { value } else { f64::NAN }))
            .collect();
    }
    let buckets = most / 2;
    let width = window / buckets as f64;
    let mut points = Vec::with_capacity(most);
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
        points.extend(kept.into_iter().take(most - points.len()));
    }
    points
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_histories_pass_through_and_keep_gaps() {
        let samples = [(0.0, 1.0), (1.0, f64::NAN), (2.0, 3.0), (3.0, 4.0)];
        let points = decimate_chart_samples(&samples, ChartSpan::new(2.5, None));
        assert_eq!(
            points.len(),
            4,
            "2.5 s before the newest sample, and the sample next to them"
        );
        assert!(points[1].1.is_nan(), "a non-finite sample stays a gap");
        assert_eq!(points[3], (3.0, 4.0));
    }

    #[test]
    fn a_past_span_keeps_its_own_detail_and_its_neighbours() {
        let samples: Vec<(f64, f64)> = (0..10_000).map(|i| (i as f64 * 0.01, i as f64)).collect();
        let points = decimate_chart_samples(&samples, ChartSpan::new(1.0, Some(50.0)));
        assert_eq!(points.len(), 103, "every sample of the second is kept");
        assert!(points[0].0 < 49.0 && points[102].0 > 50.0);
        let between = decimate_chart_samples(&samples, ChartSpan::new(0.001, Some(50.005)));
        assert_eq!(between.len(), 2, "a span between two samples keeps both");
    }

    #[test]
    fn long_histories_keep_each_bucket_extremes_within_the_limit() {
        let samples: Vec<(f64, f64)> = (0..10_000)
            .map(|i| {
                let time = i as f64 * 0.01;
                (time, if i == 5_000 { 9.0 } else { (time).sin() })
            })
            .collect();
        let points = decimate_chart_samples(&samples, ChartSpan::new(100.0, None));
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
    fn a_signal_is_paired_with_the_latest_value_of_another() {
        let xs = [(0.0, 10.0), (2.0, 20.0)];
        let samples = [
            (-1.0, 0.0),
            (0.0, 1.0),
            (1.0, 2.0),
            (2.0, f64::NAN),
            (3.0, 4.0),
        ];
        let pairs = pair_chart_samples(&xs, &samples, ChartSpan::WHOLE);
        assert_eq!(
            pairs[..2],
            [(10.0, 1.0), (10.0, 2.0)],
            "nothing before the first x"
        );
        assert!(pairs[2].0 == 20.0 && pairs[2].1.is_nan());
        assert_eq!(pairs[3], (20.0, 4.0));
        let many: Vec<_> = (0..5_000).map(|i| (f64::from(i), f64::from(i))).collect();
        let pairs = pair_chart_samples(&many, &many, ChartSpan::WHOLE);
        assert_eq!(pairs.len(), CHART_MAX_POINTS);
        assert_eq!((pairs[0].0, pairs[255].0), (0.0, 4999.0));
    }

    #[test]
    fn markers_are_kept_only_when_requested_and_bounded() {
        let mut feeds = ChartFeeds::default();
        feeds.set_requests(
            "a",
            BTreeSet::new(),
            BTreeSet::from(["IRRIGATE".to_owned()]),
        );
        feeds.record_marker("OTHER", 1.0);
        for i in 0..(CHART_MAX_MARKERS + 3) {
            feeds.record_marker("IRRIGATE", i as f64);
        }
        assert!(!feeds.markers.contains_key("OTHER"));
        assert_eq!(feeds.markers["IRRIGATE"].len(), CHART_MAX_MARKERS);
        assert_eq!(feeds.markers["IRRIGATE"][0], 3.0);
    }

    #[test]
    fn one_consumer_does_not_withdraw_the_requests_of_another() {
        let request = |signal: &str| ChartSeriesRequest {
            prim: "/A".into(),
            signal: signal.into(),
            x: None,
            span: ChartSpan::new(10.0, None),
        };
        let mut feeds = ChartFeeds::default();
        assert!(feeds.set_requests("a", [request("x"), request("y")].into(), BTreeSet::new()));
        assert!(feeds.set_requests("b", [request("y"), request("z")].into(), BTreeSet::new()));
        assert!(feeds.set_requests("a", BTreeSet::new(), BTreeSet::new()));
        assert_eq!(*feeds.requests(), [request("y"), request("z")].into());
        assert!(!feeds.set_requests("c", [request("z")].into(), BTreeSet::new()));
    }
}
