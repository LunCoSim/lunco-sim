//! The value axis of a chart, and the text of its values and time span.

/// While the time window fills, the smallest axis span as a part of the
/// values' magnitude: a drift of 0.01 on 2000 is not drawn as a cliff.
const FILLING_SPAN: f64 = 1e-3;
/// Free space added on the side where the data left the axis, as a part of
/// the data span.
const HEADROOM: f64 = 0.5;
/// The axis is fitted again when it is this many times wider than needed.
const TOO_WIDE: f64 = 4.0;

/// An axis range that stays put while the data moves inside it.
///
/// Fitting the axis to the exact data on every sample moves the whole line and
/// every tick with each new value. This range has round limits, grows with
/// headroom when a value leaves it, and is fitted again only when the data
/// needs a small part of it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SteadyRange {
    held: Option<[f64; 2]>,
}

impl SteadyRange {
    /// The range for `data`, the lowest and highest visible value. `filling`
    /// says that the samples do not span the time window yet. `None` for
    /// values that need no range: not finite, or all equal, when the caller
    /// shows its band around a flat line.
    pub fn update(&mut self, data: [f64; 2], filling: bool) -> Option<[f64; 2]> {
        let [low, high] = data;
        if !(low.is_finite() && high.is_finite() && low < high) {
            self.held = None;
            return None;
        }
        let floor = if filling {
            low.abs().max(high.abs()) * FILLING_SPAN
        } else {
            0.0
        };
        let widen = ((floor - (high - low)) * 0.5).max(0.0);
        let needed = round_out(low - widen, high + widen)?;
        let range = match self.held {
            Some(held) if held[1] - held[0] > TOO_WIDE * (needed[1] - needed[0]) => needed,
            Some(held) if held[0] <= low && high <= held[1] => held,
            Some(held) => {
                let room = (high - low) * HEADROOM;
                round_out(
                    if low < held[0] { low - room } else { needed[0] },
                    if high > held[1] {
                        high + room
                    } else {
                        needed[1]
                    },
                )?
            }
            None => needed,
        };
        self.held = Some(range);
        Some(range)
    }
}

/// The limits moved outward to multiples of a 1, 2 or 5 step.
fn round_out(low: f64, high: f64) -> Option<[f64; 2]> {
    let rough = (high - low) / 4.0;
    let decade = 10_f64.powf(rough.log10().floor());
    let step = [1.0, 2.0, 5.0, 10.0]
        .into_iter()
        .map(|factor| factor * decade)
        .find(|step| *step >= rough)?;
    let range = [(low / step).floor() * step, (high / step).ceil() * step];
    (range[0].is_finite() && range[1].is_finite() && range[0] < range[1]).then_some(range)
}

/// Vertical limits of a chart: `fixed` ones, else the visible `values` and the
/// reference with a margin; a flat line gets a band around its value. `steady`
/// widens the data limits to a range that holds still while the chart follows
/// its samples.
pub fn axis_range(
    values: impl Iterator<Item = f64>,
    reference: Option<f64>,
    fixed: [Option<f64>; 2],
    steady: impl FnOnce([f64; 2]) -> Option<[f64; 2]>,
) -> Option<(f64, f64)> {
    let mut low = f64::INFINITY;
    let mut high = f64::NEG_INFINITY;
    for value in values.chain(reference) {
        low = low.min(value);
        high = high.max(value);
    }
    if !low.is_finite() {
        return fixed[0].zip(fixed[1]);
    }
    if let Some([steady_low, steady_high]) = steady([low, high]) {
        (low, high) = (steady_low, steady_high);
    }
    if high - low < f64::EPSILON * high.abs().max(1.0) {
        let band = (high.abs() * 0.1).max(1.0);
        low -= band;
        high += band;
    } else {
        let margin = (high - low) * 0.08;
        low -= margin;
        high += margin;
    }
    let low = fixed[0].unwrap_or(low);
    let high = fixed[1].unwrap_or(high);
    (low < high).then_some((low, high))
}

/// Three significant figures, without a trailing exponent for ordinary values.
pub fn format_value(value: f64) -> String {
    let magnitude = value.abs();
    if magnitude == 0.0 {
        return "0".to_owned();
    }
    if !(1e-3..1e6).contains(&magnitude) {
        return format!("{value:.2e}");
    }
    let decimals = (2 - magnitude.log10().floor() as i32).max(0) as usize;
    format!("{value:.decimals$}")
}

/// A length of time in the unit that reads best.
pub fn format_span(seconds: f64) -> String {
    let trimmed = |value: f64| {
        let text = format_value(value);
        if text.contains('.') {
            text.trim_end_matches('0').trim_end_matches('.').to_owned()
        } else {
            text
        }
    };
    if seconds < 120.0 {
        format!("{} s", trimmed(seconds))
    } else if seconds < 7200.0 {
        format!("{} min", trimmed(seconds / 60.0))
    } else {
        format!("{} h", trimmed(seconds / 3600.0))
    }
}

/// The value and its unit; a dimensionless value has none.
pub fn with_unit(value: f64, unit: Option<&str>) -> String {
    match unit.filter(|unit| !unit.is_empty() && *unit != "1") {
        Some(unit) => format!("{} {unit}", format_value(value)),
        None => format_value(value),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The distinct ranges shown while `values` arrive one by one.
    fn ranges(values: impl IntoIterator<Item = f64>) -> Vec<[f64; 2]> {
        let mut axis = SteadyRange::default();
        let mut data = [f64::INFINITY, f64::NEG_INFINITY];
        let mut shown = Vec::new();
        for value in values {
            data = [data[0].min(value), data[1].max(value)];
            if let Some(range) = axis.update(data, true) {
                assert!(
                    range[0] <= data[0] && data[1] <= range[1],
                    "{range:?} {data:?}"
                );
                if shown.last() != Some(&range) {
                    shown.push(range);
                }
            }
        }
        shown
    }

    #[test]
    fn a_small_drift_on_a_large_value_does_not_move_the_axis() {
        let shown = ranges((0..400).map(|step| 2070.0 - f64::from(step) * 0.0023));
        assert_eq!(shown.len(), 1, "{shown:?}");
    }

    #[test]
    fn a_rising_value_grows_the_axis_in_a_few_steps() {
        let shown = ranges((0..=1200).map(|step| f64::from(step) * 0.0025));
        assert!(shown.len() < 14, "{shown:?}");
        assert!(shown.last().unwrap()[1] <= 6.0, "{shown:?}");
    }

    #[test]
    fn no_value_and_one_value_have_no_range() {
        let mut axis = SteadyRange::default();
        assert_eq!(axis.update([f64::INFINITY, f64::NEG_INFINITY], true), None);
        assert_eq!(axis.update([3.0, 3.0], true), None);
    }

    #[test]
    fn a_full_window_shows_small_changes_and_forgets_a_past_peak() {
        let mut axis = SteadyRange::default();
        let filling = axis.update([2070.0, 2070.01], true).unwrap();
        let full = axis.update([2070.0, 2070.01], false).unwrap();
        assert!(filling[1] - filling[0] > 1.0 && full[1] - full[0] < 0.05);
        axis.update([0.0, 1000.0], false);
        assert!(axis.update([0.0, 2.0], false).unwrap()[1] < 5.0);
    }

    #[test]
    fn axis_range_includes_the_reference_and_widens_a_flat_line() {
        let flat = [2.0, 2.0].into_iter();
        let (low, high) = axis_range(flat, None, [None; 2], |_| None).unwrap();
        assert!(low < 2.0 && high > 2.0);
        let values = [0.0, 1.0].into_iter();
        let (_, high) = axis_range(values, Some(10.0), [None; 2], |_| None).unwrap();
        assert!(high > 10.0);
        assert_eq!(format_value(0.012345), "0.0123");
        assert_eq!(format_value(1234.6), "1235");
        assert_eq!(format_span(3600.0), "60 min");
        assert_eq!(format_span(10.0), "10 s");
    }
}
