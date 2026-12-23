//! The prepared time-series artifact: UTC samples with units, interpolation
//! and explicit gaps.
//!
//! The `timeseries` processor writes it as JSON; consumers read it with
//! [`TimeSeries::from_json`], which rejects a file whose contents contradict
//! its own coverage. Times are UTC as POSIX seconds, so a day is always
//! 86 400 s and a leap second has no instant of its own.

use serde::{Deserialize, Serialize};
use std::io;

/// Value of [`TimeSeries::schema`] written by this version.
pub const TIME_SERIES_SCHEMA: u32 = 1;

/// How a channel is read between two samples.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Interpolation {
    /// On the straight line between the neighbouring samples.
    Linear,
    /// The last sample, until the next one.
    Hold,
}

/// What an interval longer than `max_gap_s` without a sample means.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum GapPolicy {
    /// The series must have none: preparation fails.
    Reject,
    /// The channel has no value inside the gap.
    Invalid,
    /// The last sample before the gap stays valid through it.
    Hold,
}

/// An interval of a channel without a sample, between the two samples (UTC,
/// POSIX seconds) that bound it.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SeriesGap {
    /// The last sample before the gap.
    pub start_unix_s: f64,
    /// The first sample after it.
    pub end_unix_s: f64,
}

/// One measured quantity on the series' time axis.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SeriesChannel {
    /// Name consumers select the channel by.
    pub name: String,
    /// Unit of `values`; `"1"` for a dimensionless quantity.
    pub unit: String,
    /// How to read the channel between samples.
    pub interpolation: Interpolation,
    /// Time of the first sample, UTC POSIX seconds.
    pub start_unix_s: f64,
    /// Time of the last sample, UTC POSIX seconds.
    pub end_unix_s: f64,
    /// Number of times at which the source has no value for this channel.
    pub missing: usize,
    /// Intervals longer than the series' `max_gap_s` without a sample.
    pub gaps: Vec<SeriesGap>,
    /// One entry per time; `None` where the source has no value.
    pub values: Vec<Option<f64>>,
}

/// A validated time series with its provenance.
#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TimeSeries {
    /// Layout version, [`TIME_SERIES_SCHEMA`].
    pub schema: u32,
    /// Who published the data, as the recipe states it.
    pub source: String,
    /// Licence of the data, as the recipe states it.
    pub license: String,
    /// SHA-256 of the source file the series was read from.
    pub source_sha256: String,
    /// First time of the series, RFC 3339 UTC.
    pub start_utc: String,
    /// Last time of the series, RFC 3339 UTC.
    pub end_utc: String,
    /// Longest interval between samples that is not a gap, in seconds.
    pub max_gap_s: f64,
    /// What a longer interval means.
    pub gap_policy: GapPolicy,
    /// Strictly increasing times, UTC POSIX seconds.
    pub time_unix_s: Vec<f64>,
    /// Quantities measured at those times.
    pub channels: Vec<SeriesChannel>,
}

/// The authored half of a channel, before its coverage is known.
#[derive(Debug, Clone)]
pub struct ChannelSamples {
    /// Channel name.
    pub name: String,
    /// Unit of `values`.
    pub unit: String,
    /// How to read between samples.
    pub interpolation: Interpolation,
    /// One entry per time.
    pub values: Vec<Option<f64>>,
}

/// Provenance and gap handling stated by the recipe.
#[derive(Debug, Clone)]
pub struct SeriesTerms {
    /// Who published the data.
    pub source: String,
    /// Licence of the data.
    pub license: String,
    /// SHA-256 of the source file.
    pub source_sha256: String,
    /// Longest interval that is not a gap, in seconds.
    pub max_gap_s: f64,
    /// What a longer interval means.
    pub gap_policy: GapPolicy,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// RFC 3339 text of a UTC POSIX time, with a fraction only when it has one.
pub fn utc_text(unix_s: f64) -> io::Result<String> {
    let micros = (unix_s * 1e6).round();
    // `as` saturates, and chrono refuses the saturated value.
    chrono::DateTime::from_timestamp_micros(micros as i64)
        .filter(|_| unix_s.is_finite())
        .map(|time| time.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true))
        .ok_or_else(|| {
            invalid(format!(
                "time {unix_s} s is outside the supported UTC range"
            ))
        })
}

impl TimeSeries {
    /// Measure coverage and gaps, and admit the series if it obeys `terms`.
    pub fn new(
        terms: SeriesTerms,
        time_unix_s: Vec<f64>,
        channels: Vec<ChannelSamples>,
    ) -> io::Result<Self> {
        for (field, value) in [("source", &terms.source), ("license", &terms.license)] {
            if value.trim().is_empty() {
                return Err(invalid(format!("time series needs a {field}")));
            }
        }
        if terms.source_sha256.len() != 64
            || !terms.source_sha256.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Err(invalid("time series needs the SHA-256 of its source"));
        }
        if !(terms.max_gap_s.is_finite() && terms.max_gap_s > 0.0) {
            return Err(invalid(format!(
                "max_gap_s must be a positive number of seconds, not {}",
                terms.max_gap_s
            )));
        }
        let (Some(first), Some(last)) = (time_unix_s.first(), time_unix_s.last()) else {
            return Err(invalid("time series has no samples"));
        };
        let (start_utc, end_utc) = (utc_text(*first)?, utc_text(*last)?);
        for pair in time_unix_s.windows(2) {
            if !(pair[1] > pair[0]) {
                return Err(invalid(format!(
                    "times must increase: {} follows {}",
                    utc_text(pair[1])?,
                    utc_text(pair[0])?
                )));
            }
        }
        if channels.is_empty() {
            return Err(invalid("time series has no channels"));
        }
        let mut names = std::collections::BTreeSet::new();
        let channels = channels
            .into_iter()
            .map(|channel| {
                if channel.name.trim().is_empty() || !names.insert(channel.name.clone()) {
                    return Err(invalid(format!(
                        "channel name '{}' is empty or repeated",
                        channel.name
                    )));
                }
                measure(channel, &time_unix_s, &terms)
            })
            .collect::<io::Result<Vec<_>>>()?;
        Ok(Self {
            schema: TIME_SERIES_SCHEMA,
            source: terms.source,
            license: terms.license,
            source_sha256: terms.source_sha256,
            start_utc,
            end_utc,
            max_gap_s: terms.max_gap_s,
            gap_policy: terms.gap_policy,
            time_unix_s,
            channels,
        })
    }

    /// Read a prepared artifact, rejecting one that does not describe itself
    /// correctly.
    pub fn from_json(bytes: &[u8]) -> io::Result<Self> {
        let series: Self =
            serde_json::from_slice(bytes).map_err(|error| invalid(error.to_string()))?;
        let measured = Self::new(
            SeriesTerms {
                source: series.source.clone(),
                license: series.license.clone(),
                source_sha256: series.source_sha256.clone(),
                max_gap_s: series.max_gap_s,
                gap_policy: series.gap_policy,
            },
            series.time_unix_s.clone(),
            series
                .channels
                .iter()
                .map(|channel| ChannelSamples {
                    name: channel.name.clone(),
                    unit: channel.unit.clone(),
                    interpolation: channel.interpolation,
                    values: channel.values.clone(),
                })
                .collect(),
        )?;
        if measured != series {
            return Err(invalid(
                "time series layout version, coverage or gaps do not match its samples",
            ));
        }
        Ok(series)
    }

    /// Encode the artifact.
    pub fn to_json(&self) -> io::Result<Vec<u8>> {
        serde_json::to_vec(self).map_err(|error| invalid(error.to_string()))
    }
}

fn measure(
    channel: ChannelSamples,
    times: &[f64],
    terms: &SeriesTerms,
) -> io::Result<SeriesChannel> {
    let ChannelSamples {
        name,
        unit,
        interpolation,
        values,
    } = channel;
    if unit.trim().is_empty() {
        return Err(invalid(format!(
            "channel '{name}' needs a unit (\"1\" for a dimensionless quantity)"
        )));
    }
    if values.len() != times.len() {
        return Err(invalid(format!(
            "channel '{name}' has {} values for {} times",
            values.len(),
            times.len()
        )));
    }
    if values.iter().flatten().any(|value| !value.is_finite()) {
        return Err(invalid(format!(
            "channel '{name}' has a value that is not finite"
        )));
    }
    let present: Vec<f64> = times
        .iter()
        .zip(&values)
        .filter_map(|(time, value)| value.map(|_| *time))
        .collect();
    let (Some(&start_unix_s), Some(&end_unix_s)) = (present.first(), present.last()) else {
        return Err(invalid(format!("channel '{name}' has no values")));
    };
    let gaps: Vec<SeriesGap> = present
        .windows(2)
        .filter(|pair| pair[1] - pair[0] > terms.max_gap_s)
        .map(|pair| SeriesGap {
            start_unix_s: pair[0],
            end_unix_s: pair[1],
        })
        .collect();
    if terms.gap_policy == GapPolicy::Reject
        && let Some(gap) = gaps.first()
    {
        return Err(invalid(format!(
            "channel '{name}' has {} gap(s) longer than {} s; the first is from {} to {}",
            gaps.len(),
            terms.max_gap_s,
            utc_text(gap.start_unix_s)?,
            utc_text(gap.end_unix_s)?
        )));
    }
    Ok(SeriesChannel {
        name,
        unit,
        interpolation,
        start_unix_s,
        end_unix_s,
        missing: values.len() - present.len(),
        gaps,
        values,
    })
}
