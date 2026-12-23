//! Totals of timestamped samples over equal UTC periods, such as days, with
//! the part of each period the samples account for.
//!
//! A period without samples has no total, and a period that is only partly
//! accounted for is marked as such: a missing interval never reads as zero.

use serde::{Deserialize, Serialize};

/// Most periods one call spans; more means a wrong time unit or period.
const MAX_PERIODS: f64 = 1.0e6;
const DAY_S: f64 = 86_400.0;
/// Rounding of POSIX seconds in the coverage of one period, s.
const COVERAGE_TOLERANCE_S: f64 = 1.0e-3;

/// What one sample states.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum TotalOf {
    /// The amount since the sample before it. It counts in the period of its
    /// own time.
    Increment,
    /// The reading of a counter that only grows. The difference between two
    /// readings is spread evenly over the time between them.
    Counter,
}

/// What to do with a sample whose time was already given.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Duplicates {
    /// Refuse the samples.
    Reject,
    /// Keep the sample given first.
    First,
    /// Keep the sample given last.
    Last,
}

/// What to do with a sample older than one given before it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Late {
    /// Refuse the samples.
    Reject,
    /// Leave the late sample out.
    Drop,
    /// Count it at its own time.
    Sort,
}

/// The periods to total over and the treatment of irregular samples.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Periods {
    /// Start of a period, seconds after 00:00 UTC.
    pub boundary_s: f64,
    /// Length of a period, s.
    #[serde(default = "day")]
    pub period_s: f64,
    /// Treatment of a repeated time.
    pub duplicates: Duplicates,
    /// Treatment of a sample out of order.
    pub late: Late,
}

fn day() -> f64 {
    DAY_S
}

/// The total of one period: after its start, up to and including its end.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PeriodTotal {
    /// Start of the period, UTC POSIX seconds.
    pub start_unix_s: f64,
    /// End of the period, UTC POSIX seconds.
    pub end_unix_s: f64,
    /// Amount the samples state for the period; `None` when they state none.
    pub total: Option<f64>,
    /// Share of the period the samples account for, 0 to 1.
    pub coverage: f64,
    /// Counter resets seen; the amount around a reset is unknown.
    pub resets: u32,
    /// Whether `total` is the amount of the whole period.
    pub complete: bool,
}

struct Tally {
    periods: Periods,
    first: f64,
    totals: Vec<PeriodTotal>,
}

impl Periods {
    fn start(&self, index: f64) -> f64 {
        self.boundary_s + index * self.period_s
    }

    /// The period a time belongs to; a period includes its end.
    fn ending(&self, unix_s: f64) -> f64 {
        ((unix_s - self.boundary_s) / self.period_s).ceil() - 1.0
    }

    /// The period that runs just after a time.
    fn running(&self, unix_s: f64) -> f64 {
        ((unix_s - self.boundary_s) / self.period_s).floor()
    }

    fn check(&self, max_gap_s: f64) -> Result<(), String> {
        if !self.boundary_s.is_finite() {
            return Err("boundary_s must be a finite number of seconds".into());
        }
        for (name, value) in [("period_s", self.period_s), ("max_gap_s", max_gap_s)] {
            if !(value.is_finite() && value > 0.0) {
                return Err(format!(
                    "{name} must be a positive number of seconds, not {value}"
                ));
            }
        }
        Ok(())
    }

    /// The samples in increasing time, with repeated and late ones settled.
    fn settle(&self, samples: &[(f64, Option<f64>)]) -> Result<Vec<(f64, Option<f64>)>, String> {
        let mut ordered = samples.to_vec();
        if let Some(index) = samples
            .iter()
            .position(|(time, value)| !time.is_finite() || value.is_some_and(|v| !v.is_finite()))
        {
            return Err(format!("sample {index} is not finite"));
        }
        if self.late == Late::Sort {
            ordered.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        let mut settled: Vec<(f64, Option<f64>)> = Vec::with_capacity(ordered.len());
        for sample in ordered {
            match settled.last_mut() {
                Some(last) if sample.0 < last.0 => {
                    if self.late == Late::Reject {
                        return Err(format!(
                            "the sample at {} s comes after the one at {} s",
                            sample.0, last.0
                        ));
                    }
                }
                Some(last) if sample.0 == last.0 => match self.duplicates {
                    Duplicates::Reject => {
                        return Err(format!("the time {} s is given twice", sample.0));
                    }
                    Duplicates::First => {}
                    Duplicates::Last => *last = sample,
                },
                _ => settled.push(sample),
            }
        }
        Ok(settled)
    }

    /// Total `samples` (UTC POSIX seconds, and a value or none) over every
    /// period they reach. An interval longer than `max_gap_s` between two
    /// samples is not accounted for.
    pub fn totals(
        &self,
        of: TotalOf,
        max_gap_s: f64,
        samples: &[(f64, Option<f64>)],
    ) -> Result<Vec<PeriodTotal>, String> {
        self.check(max_gap_s)?;
        let samples = self.settle(samples)?;
        let (Some((first, first_value)), Some((last, _))) =
            (samples.first().copied(), samples.last().copied())
        else {
            return Ok(Vec::new());
        };
        let from = match of {
            TotalOf::Increment => self.ending(first),
            TotalOf::Counter => self.running(first),
        };
        let count = (self.ending(last) - from + 1.0).max(0.0);
        if count > MAX_PERIODS {
            return Err(format!(
                "the samples span {count} periods; check the unit of their times"
            ));
        }
        let mut tally = Tally {
            periods: *self,
            first: from,
            totals: (0..count as u64)
                .map(|index| {
                    let index = from + index as f64;
                    PeriodTotal {
                        start_unix_s: self.start(index),
                        end_unix_s: self.start(index + 1.0),
                        total: None,
                        coverage: 0.0,
                        resets: 0,
                        complete: false,
                    }
                })
                .collect(),
        };
        match of {
            TotalOf::Increment => {
                if let Some(value) = first_value {
                    tally.at(first).add(value);
                }
                for pair in samples.windows(2) {
                    // A time without a value leaves the interval before it open.
                    let Some(value) = pair[1].1 else { continue };
                    tally.at(pair[1].0).add(value);
                    if pair[1].0 - pair[0].0 <= max_gap_s {
                        tally.spread(pair[0].0, pair[1].0, None);
                    }
                }
            }
            TotalOf::Counter => {
                let readings: Vec<(f64, f64)> = samples
                    .iter()
                    .filter_map(|(time, value)| Some((*time, (*value)?)))
                    .collect();
                for pair in readings.windows(2) {
                    let ((start, before), (end, after)) = (pair[0], pair[1]);
                    if after < before {
                        tally.at(end).resets += 1;
                    } else if end - start <= max_gap_s {
                        tally.spread(start, end, Some(after - before));
                    } else if self.running(start) == self.ending(end) {
                        // The counter kept the amount; only its timing is lost.
                        tally.at(end).add(after - before);
                    }
                }
            }
        }
        Ok(tally.finish())
    }
}

impl PeriodTotal {
    fn add(&mut self, amount: f64) {
        self.total = Some(self.total.unwrap_or(0.0) + amount);
    }
}

impl Tally {
    fn at(&mut self, unix_s: f64) -> &mut PeriodTotal {
        let index = self.periods.ending(unix_s) - self.first;
        &mut self.totals[index as usize]
    }

    /// Account for an interval, and share an amount over it by time.
    fn spread(&mut self, start: f64, end: f64, amount: Option<f64>) {
        let from = (self.periods.running(start) - self.first) as usize;
        for period in &mut self.totals[from..] {
            let covered = end.min(period.end_unix_s) - start.max(period.start_unix_s);
            if covered <= 0.0 {
                break;
            }
            // Seconds until `finish`.
            period.coverage += covered;
            if let Some(amount) = amount {
                period.add(amount * (covered / (end - start)));
            }
        }
    }

    fn finish(mut self) -> Vec<PeriodTotal> {
        let length = self.periods.period_s;
        for period in &mut self.totals {
            period.complete = period.total.is_some()
                && period.resets == 0
                && period.coverage >= length - COVERAGE_TOLERANCE_S;
            period.coverage = if period.complete {
                1.0
            } else {
                (period.coverage / length).min(1.0)
            };
        }
        self.totals
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: f64 = 3600.0;

    fn days(duplicates: Duplicates, late: Late) -> Periods {
        Periods {
            boundary_s: 0.0,
            period_s: DAY_S,
            duplicates,
            late,
        }
    }

    fn brief(totals: &[PeriodTotal]) -> Vec<(Option<f64>, f64, bool)> {
        totals
            .iter()
            .map(|period| (period.total, period.coverage, period.complete))
            .collect()
    }

    /// Hourly samples from 00:00 for `hours`, each with `value(hour)`.
    fn hourly(hours: u32, value: impl Fn(u32) -> Option<f64>) -> Vec<(f64, Option<f64>)> {
        (0..=hours)
            .map(|hour| (f64::from(hour) * HOUR, value(hour)))
            .collect()
    }

    #[test]
    fn an_increment_at_the_boundary_belongs_to_the_day_it_ends() {
        let strict = days(Duplicates::Reject, Late::Reject);
        let samples = hourly(48, |hour| Some(if hour == 24 { 5.0 } else { 1.0 }));
        let totals = strict.totals(TotalOf::Increment, HOUR, &samples).unwrap();
        assert_eq!(
            brief(&totals),
            [
                (Some(1.0), 0.0, false),
                (Some(28.0), 1.0, true),
                (Some(24.0), 1.0, true)
            ]
        );
        let shifted = Periods {
            boundary_s: 6.0 * HOUR,
            ..strict
        };
        let totals = shifted.totals(TotalOf::Increment, HOUR, &samples).unwrap();
        assert_eq!(totals[1].start_unix_s, 6.0 * HOUR);
        assert_eq!((totals[1].total, totals[1].complete), (Some(28.0), true));
        assert!(!totals[0].complete && !totals[2].complete);
    }

    #[test]
    fn a_missing_interval_is_incomplete_and_an_empty_day_has_no_total() {
        let strict = days(Duplicates::Reject, Late::Reject);
        let mut samples = hourly(96, |hour| (hour != 5).then_some(1.0));
        // Nothing between 30 h and 80 h: the third day has no sample.
        samples.retain(|(time, _)| *time <= 30.0 * HOUR || *time >= 80.0 * HOUR);
        let totals = strict.totals(TotalOf::Increment, HOUR, &samples).unwrap();
        assert_eq!(
            brief(&totals)[1..],
            [
                (Some(23.0), 23.0 / 24.0, false),
                (Some(6.0), 0.25, false),
                (None, 0.0, false),
                (Some(17.0), 16.0 / 24.0, false)
            ]
        );
    }

    #[test]
    fn a_counter_is_differenced_across_midnight_and_a_reset_is_flagged() {
        let strict = days(Duplicates::Reject, Late::Reject);
        let samples: Vec<_> = (0..=36)
            .map(|step| {
                let hour = f64::from(step) * 2.0 + 1.0;
                let since = if hour > 60.0 { hour - 60.0 } else { hour };
                (hour * HOUR, Some(since * 10.0))
            })
            .collect();
        let totals = strict
            .totals(TotalOf::Counter, 2.0 * HOUR, &samples)
            .unwrap();
        assert_eq!(totals.len(), 4);
        assert!((totals[1].total.unwrap() - 240.0).abs() < 1e-9 && totals[1].complete);
        // The first reading is at 01:00, and the third day has the reset.
        assert!(!totals[0].complete && totals[0].resets == 0);
        assert_eq!((totals[2].resets, totals[2].complete), (1, false));
        assert!((totals[2].total.unwrap() - 220.0).abs() < 1e-9);
    }

    #[test]
    fn a_counter_keeps_its_amount_over_a_gap_only_within_one_day() {
        let strict = days(Duplicates::Reject, Late::Reject);
        let samples = [
            (0.0, Some(0.0)),
            (20.0 * HOUR, Some(7.0)),
            (30.0 * HOUR, Some(9.0)),
        ];
        let totals = strict.totals(TotalOf::Counter, HOUR, &samples).unwrap();
        assert_eq!(
            brief(&totals),
            [(Some(7.0), 0.0, false), (None, 0.0, false)]
        );
    }

    #[test]
    fn repeated_and_late_samples_follow_the_stated_policy() {
        let samples = [
            (1.0, Some(1.0)),
            (3.0, Some(3.0)),
            (3.0, Some(30.0)),
            (2.0, Some(2.0)),
        ];
        let total = |duplicates, late| {
            days(duplicates, late)
                .totals(TotalOf::Increment, HOUR, &samples)
                .map(|totals| totals[0].total.unwrap())
        };
        assert_eq!(total(Duplicates::First, Late::Drop), Ok(4.0));
        assert_eq!(total(Duplicates::Last, Late::Drop), Ok(31.0));
        assert_eq!(total(Duplicates::Last, Late::Sort), Ok(33.0));
        let repeated = total(Duplicates::Reject, Late::Sort).unwrap_err();
        assert!(repeated.contains("given twice"), "{repeated}");
        let late = total(Duplicates::First, Late::Reject).unwrap_err();
        assert!(late.contains("comes after"), "{late}");
        let milliseconds = days(Duplicates::Reject, Late::Reject)
            .totals(
                TotalOf::Counter,
                HOUR,
                &[(0.0, Some(0.0)), (1.8e15, Some(1.0))],
            )
            .unwrap_err();
        assert!(milliseconds.contains("check the unit"), "{milliseconds}");
    }
}
