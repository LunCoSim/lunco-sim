//! `kind = "timeseries"`: a CSV or JSON table into a validated
//! [`TimeSeries`] artifact.

use crate::process::ProcessControl;
use chrono::{DateTime, FixedOffset, NaiveDate, NaiveDateTime, NaiveTime, TimeZone};
use lunco_assets_datasets::{
    ProcessConfig,
    timeseries::{ChannelSamples, GapPolicy, Interpolation, SeriesTerms, TimeSeries},
};
use serde::Deserialize;
use std::{io, path::Path};

/// Rows read between two cancellation checks.
const ROWS_PER_CHECK: usize = 4096;

/// The recipe's `series` table.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SeriesRecipe {
    format: TableFormat,
    source: String,
    license: String,
    /// CSV: lines before the header. JSON tables have none.
    #[serde(default)]
    skip_lines: usize,
    /// CSV: one-character field separator, a comma when omitted.
    delimiter: Option<char>,
    /// JSON: dotted path of the table, the document itself when omitted.
    records: Option<String>,
    /// Cell texts that mean "no value"; an empty cell and JSON null always do.
    #[serde(default)]
    missing: Vec<String>,
    max_gap_s: f64,
    gap_policy: GapPolicy,
    time: TimeRecipe,
    channels: Vec<ChannelRecipe>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum TableFormat {
    Csv,
    Json,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TimeRecipe {
    column: String,
    /// `iso8601` (when omitted), `unix_s`, `unix_ms`, or a strftime pattern.
    #[serde(default = "iso8601")]
    format: String,
    /// Offset of times that do not state one, such as `+00:00`.
    utc_offset: Option<String>,
}

fn iso8601() -> String {
    "iso8601".to_owned()
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ChannelRecipe {
    name: String,
    /// Source column, the channel's name when omitted.
    column: Option<String>,
    /// Unit after `scale` and `offset`.
    unit: String,
    interpolation: Interpolation,
    #[serde(default = "one")]
    scale: f64,
    #[serde(default)]
    offset: f64,
}

fn one() -> f64 {
    1.0
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

/// One source row: where it is, and its selected cells in recipe order.
struct Row {
    place: String,
    cells: Vec<Option<String>>,
}

/// Prepare one time series.
pub(crate) fn process(
    source: &Path,
    output: &Path,
    config: &ProcessConfig,
    control: &ProcessControl,
) -> io::Result<()> {
    let recipe: SeriesRecipe = config
        .parameters
        .get("series")
        .cloned()
        .ok_or_else(|| invalid("a timeseries process needs a `series` table"))?
        .try_into()
        .map_err(|error| invalid(format!("series: {error}")))?;
    control.report_step("reading samples");
    let bytes = std::fs::read(source)?;
    let series = prepare(&bytes, recipe, control)?;
    std::fs::write(output, series.to_json()?)
}

fn prepare(bytes: &[u8], recipe: SeriesRecipe, control: &ProcessControl) -> io::Result<TimeSeries> {
    let columns: Vec<&str> = std::iter::once(recipe.time.column.as_str())
        .chain(
            recipe
                .channels
                .iter()
                .map(|channel| channel.column.as_deref().unwrap_or(&channel.name)),
        )
        .collect();
    let rows = match recipe.format {
        TableFormat::Csv => csv_rows(bytes, &recipe, &columns, control)?,
        TableFormat::Json => json_rows(bytes, &recipe, &columns)?,
    };
    let offset = recipe
        .time
        .utc_offset
        .as_deref()
        .map(|text| {
            text.parse::<FixedOffset>()
                .map_err(|_| invalid(format!("utc_offset '{text}' is not of the form +00:00")))
        })
        .transpose()?;
    let mut times: Vec<f64> = Vec::with_capacity(rows.len());
    let mut values: Vec<Vec<Option<f64>>> = recipe
        .channels
        .iter()
        .map(|_| Vec::with_capacity(rows.len()))
        .collect();
    for (index, row) in rows.iter().enumerate() {
        if index % ROWS_PER_CHECK == 0 {
            control.check()?;
        }
        let (time, cells) = row
            .cells
            .split_first()
            .ok_or_else(|| invalid("time series row has no cells"))?;
        let time = time
            .as_deref()
            .ok_or_else(|| invalid(format!("{}: the time is missing", row.place)))
            .and_then(|text| {
                unix_seconds(text, &recipe.time.format, offset)
                    .map_err(|error| invalid(format!("{}: {error}", row.place)))
            })?;
        if times.last().is_some_and(|last| time <= *last) {
            return Err(invalid(format!(
                "{}: time '{}' is not later than the row before it",
                row.place,
                row.cells[0].as_deref().unwrap_or_default()
            )));
        }
        times.push(time);
        for ((cell, channel), values) in cells.iter().zip(&recipe.channels).zip(&mut values) {
            let value = match cell.as_deref() {
                Some(text) if !recipe.missing.iter().any(|missing| missing == text) => {
                    let value = text
                        .parse::<f64>()
                        .ok()
                        .map(|value| value * channel.scale + channel.offset)
                        .filter(|value| value.is_finite())
                        .ok_or_else(|| {
                            invalid(format!(
                                "{}: channel '{}' has '{text}', not a number",
                                row.place, channel.name
                            ))
                        })?;
                    Some(value)
                }
                _ => None,
            };
            values.push(value);
        }
    }
    TimeSeries::new(
        SeriesTerms {
            source: recipe.source,
            license: recipe.license,
            source_sha256: lunco_assets_datasets::pipeline::digest(bytes),
            max_gap_s: recipe.max_gap_s,
            gap_policy: recipe.gap_policy,
        },
        times,
        recipe
            .channels
            .into_iter()
            .zip(values)
            .map(|(channel, values)| ChannelSamples {
                name: channel.name,
                unit: channel.unit,
                interpolation: channel.interpolation,
                values,
            })
            .collect(),
    )
}

fn csv_rows(
    bytes: &[u8],
    recipe: &SeriesRecipe,
    columns: &[&str],
    control: &ProcessControl,
) -> io::Result<Vec<Row>> {
    if recipe.records.is_some() {
        return Err(invalid(
            "`records` selects a JSON table; a CSV file has one",
        ));
    }
    let delimiter = recipe.delimiter.unwrap_or(',');
    let delimiter = u8::try_from(delimiter)
        .ok()
        .filter(u8::is_ascii)
        .ok_or_else(|| invalid(format!("delimiter '{delimiter}' is not an ASCII character")))?;
    let mut table = bytes;
    for _ in 0..recipe.skip_lines {
        let end = table
            .iter()
            .position(|byte| *byte == b'\n')
            .ok_or_else(|| invalid("skip_lines skips the whole file"))?;
        table = &table[end + 1..];
    }
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(delimiter)
        .trim(csv::Trim::All)
        .from_reader(table);
    let header = reader
        .headers()
        .map_err(|error| invalid(error.to_string()))?
        .clone();
    let positions = columns
        .iter()
        .map(|column| {
            let mut found = header
                .iter()
                .enumerate()
                .filter(|(_, name)| name == column)
                .map(|(index, _)| index);
            match (found.next(), found.next()) {
                (Some(index), None) => Ok(index),
                (Some(_), Some(_)) => Err(invalid(format!("column '{column}' appears twice"))),
                _ => Err(invalid(format!(
                    "no column '{column}'; the header has: {}",
                    header.iter().collect::<Vec<_>>().join(", ")
                ))),
            }
        })
        .collect::<io::Result<Vec<_>>>()?;
    let mut rows = Vec::new();
    for record in reader.records() {
        if rows.len() % ROWS_PER_CHECK == 0 {
            control.check()?;
        }
        let record = record.map_err(|error| invalid(error.to_string()))?;
        let line = record.position().map_or(0, csv::Position::line) + recipe.skip_lines as u64;
        rows.push(Row {
            place: format!("line {line}"),
            cells: positions
                .iter()
                .map(|index| {
                    record
                        .get(*index)
                        .filter(|text| !text.is_empty())
                        .map(str::to_owned)
                })
                .collect(),
        });
    }
    Ok(rows)
}

/// A JSON table is an array of objects, or an object of equally long arrays.
fn json_rows(bytes: &[u8], recipe: &SeriesRecipe, columns: &[&str]) -> io::Result<Vec<Row>> {
    if recipe.skip_lines != 0 || recipe.delimiter.is_some() {
        return Err(invalid("`skip_lines` and `delimiter` apply to CSV only"));
    }
    let document: serde_json::Value =
        serde_json::from_slice(bytes).map_err(|error| invalid(error.to_string()))?;
    let mut table = &document;
    if let Some(path) = &recipe.records {
        for key in path.split('.') {
            table = table
                .get(key)
                .ok_or_else(|| invalid(format!("the document has no '{path}'")))?;
        }
    }
    let cell = |value: &serde_json::Value, row: usize, column: &str| match value {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::Number(number) => Ok(Some(number.to_string())),
        serde_json::Value::String(text) => {
            Ok(Some(text.trim().to_owned()).filter(|text| !text.is_empty()))
        }
        _ => Err(invalid(format!(
            "entry {row}: '{column}' is not a number, a text or null"
        ))),
    };
    if let Some(entries) = table.as_array() {
        return entries
            .iter()
            .enumerate()
            .map(|(row, entry)| {
                Ok(Row {
                    place: format!("entry {row}"),
                    cells: columns
                        .iter()
                        .map(|column| {
                            let value = entry
                                .get(column)
                                .ok_or_else(|| invalid(format!("entry {row} has no '{column}'")))?;
                            cell(value, row, column)
                        })
                        .collect::<io::Result<_>>()?,
                })
            })
            .collect();
    }
    let arrays = columns
        .iter()
        .map(|column| {
            table
                .get(column)
                .and_then(serde_json::Value::as_array)
                .ok_or_else(|| invalid(format!("the JSON table has no array '{column}'")))
        })
        .collect::<io::Result<Vec<_>>>()?;
    let length = arrays.first().map_or(0, |array| array.len());
    if let Some(index) = arrays.iter().position(|array| array.len() != length) {
        return Err(invalid(format!(
            "'{}' has {} entries but '{}' has {length}",
            columns[index],
            arrays[index].len(),
            columns[0]
        )));
    }
    (0..length)
        .map(|row| {
            Ok(Row {
                place: format!("entry {row}"),
                cells: arrays
                    .iter()
                    .zip(columns)
                    .map(|(array, column)| cell(&array[row], row, column))
                    .collect::<io::Result<_>>()?,
            })
        })
        .collect()
}

/// UTC POSIX seconds of one source time.
fn unix_seconds(text: &str, format: &str, offset: Option<FixedOffset>) -> io::Result<f64> {
    let number = |per_second: f64| {
        text.parse::<f64>()
            .ok()
            .filter(|value| value.is_finite())
            .map(|value| value / per_second)
            .ok_or_else(|| invalid(format!("time '{text}' is not a number")))
    };
    let (stated, local) = match format {
        "unix_s" => return number(1.0),
        "unix_ms" => return number(1000.0),
        "iso8601" => (
            DateTime::parse_from_rfc3339(text)
                .or_else(|_| DateTime::parse_from_str(text, "%Y-%m-%dT%H:%M%#z"))
                .ok(),
            [
                "%Y-%m-%dT%H:%M:%S%.f",
                "%Y-%m-%d %H:%M:%S%.f",
                "%Y-%m-%dT%H:%M",
                "%Y-%m-%d %H:%M",
            ]
            .iter()
            .find_map(|pattern| NaiveDateTime::parse_from_str(text, pattern).ok())
            .or_else(|| midnight(text, "%Y-%m-%d")),
        ),
        pattern if pattern.contains('%') => (
            DateTime::parse_from_str(text, pattern).ok(),
            NaiveDateTime::parse_from_str(text, pattern)
                .ok()
                .or_else(|| midnight(text, pattern)),
        ),
        other => {
            return Err(invalid(format!(
                "time format '{other}' is not iso8601, unix_s, unix_ms or a strftime pattern"
            )));
        }
    };
    let time = match (stated, local, offset) {
        (Some(time), _, _) => time,
        (None, Some(local), Some(offset)) => offset
            .from_local_datetime(&local)
            .single()
            .ok_or_else(|| invalid(format!("time '{text}' has no UTC instant")))?,
        (None, Some(_), None) => {
            return Err(invalid(format!(
                "time '{text}' does not state its UTC offset; set time.utc_offset"
            )));
        }
        (None, None, _) => {
            return Err(invalid(format!(
                "time '{text}' is not in format '{format}'"
            )));
        }
    };
    Ok(time.timestamp() as f64 + f64::from(time.timestamp_subsec_nanos()) / 1e9)
}

fn midnight(text: &str, pattern: &str) -> Option<NaiveDateTime> {
    NaiveDate::parse_from_str(text, pattern)
        .ok()
        .map(|date| date.and_time(NaiveTime::MIN))
}

#[cfg(test)]
mod tests {
    use super::*;

    const WEATHER: &str = "latitude,longitude\n10,20\n\ntime,rain (mm),temp (F)\n\
        2026-03-29T00:00,0.5,32\n2026-03-29T01:00,,50\n2026-03-29T02:00,1.5,-999\n2026-03-29T06:00,0,212\n";

    fn recipe(changes: &str) -> toml::Table {
        let mut table: toml::Table = toml::from_str(
            r#"
            format = "csv"
            source = "Example weather"
            license = "CC BY 4.0"
            skip_lines = 3
            missing = ["-999"]
            max_gap_s = 7200
            gap_policy = "invalid"
            time = { column = "time", utc_offset = "+00:00" }
            channels = [
              { name = "rain", column = "rain (mm)", unit = "m", scale = 0.001, interpolation = "hold" },
              { name = "temperature", column = "temp (F)", unit = "K", scale = 0.5555555555555556, offset = 255.3722222222222, interpolation = "linear" },
            ]"#,
        )
        .unwrap();
        table.extend(toml::from_str::<toml::Table>(changes).unwrap());
        table
    }

    fn run(text: &str, changes: &str) -> Result<TimeSeries, String> {
        let recipe = recipe(changes)
            .try_into()
            .map_err(|error: toml::de::Error| error.to_string())?;
        prepare(text.as_bytes(), recipe, &ProcessControl::unrestricted())
            .map_err(|error| error.to_string())
    }

    #[test]
    fn csv_becomes_utc_samples_with_units_coverage_and_gaps() {
        let series = run(WEATHER, "").unwrap();
        assert_eq!(series.start_utc, "2026-03-29T00:00:00Z");
        assert_eq!(series.end_utc, "2026-03-29T06:00:00Z");
        assert_eq!(series.time_unix_s[1] - series.time_unix_s[0], 3600.0);
        let [rain, temperature] = series.channels.as_slice() else {
            panic!("two channels");
        };
        assert_eq!(rain.values, [Some(0.0005), None, Some(0.0015), Some(0.0)]);
        // A missing hour is bridged by `max_gap_s`; the four hours after are not.
        assert_eq!((rain.missing, rain.gaps.len()), (1, 1));
        assert_eq!(rain.gaps[0].start_unix_s, series.time_unix_s[2]);
        // The missing sample widens this channel's own gap.
        assert_eq!(temperature.gaps[0].start_unix_s, series.time_unix_s[1]);
        assert!((temperature.values[3].unwrap() - 373.15).abs() < 1e-9);

        let bytes = series.to_json().unwrap();
        assert_eq!(TimeSeries::from_json(&bytes).unwrap(), series);
        let mut altered = series;
        altered.channels[0].values[1] = Some(1.0);
        let error = TimeSeries::from_json(&altered.to_json().unwrap()).unwrap_err();
        assert!(
            error.to_string().contains("do not match its samples"),
            "{error}"
        );
    }

    #[test]
    fn json_tables_of_arrays_and_of_objects_agree() {
        let arrays = r#"{"hourly":{"time":[0,60],"t":[1,null]}}"#;
        let objects = r#"[{"time":0,"t":1},{"time":60,"t":null}]"#;
        let common = "format='json'\nskip_lines=0\ntime={column='time',format='unix_s'}\n\
            channels=[{name='t',unit='1',interpolation='linear'}]\n";
        let arrays = run(arrays, &format!("{common}records='hourly'")).unwrap();
        let objects = run(objects, common).unwrap();
        assert_eq!(arrays.time_unix_s, objects.time_unix_s);
        assert_eq!(arrays.channels, objects.channels);
        assert_ne!(arrays.source_sha256, objects.source_sha256);
    }

    #[test]
    fn times_become_utc() {
        let plus_one = Some("+01:00".parse().unwrap());
        for (text, format, offset, expected) in [
            ("1970-01-01T00:00:01.5Z", "iso8601", None, 1.5),
            ("1970-01-01T01:00+01:00", "iso8601", None, 0.0),
            ("1970-01-01T01:00Z", "iso8601", plus_one, 3600.0),
            ("1970-01-01 01:00:00", "iso8601", plus_one, 0.0),
            ("1970-01-02", "iso8601", plus_one, 82_800.0),
            ("02/01/1970 01:00", "%d/%m/%Y %H:%M", plus_one, 86_400.0),
            ("1500", "unix_ms", None, 1.5),
        ] {
            assert_eq!(
                unix_seconds(text, format, offset).unwrap(),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn bad_sources_and_recipes_name_the_problem() {
        let swapped = WEATHER.replace("29T02:00", "29T00:30");
        let words = WEATHER.replace("0.5,32", "wet,32");
        let short = WEATHER.replace("0.5,32", "0.5");
        for (text, changes, expected) in [
            (
                WEATHER,
                "gap_policy='reject'",
                "from 2026-03-29T02:00:00Z to 2026-03-29T06:00:00Z",
            ),
            (
                WEATHER,
                "time={column='time'}",
                "line 5: time '2026-03-29T00:00' does not state its UTC offset",
            ),
            (
                WEATHER,
                "time={column='when',utc_offset='+00:00'}",
                "no column 'when'",
            ),
            (WEATHER, "license=' '", "needs a license"),
            (WEATHER, "max_gap_s=0", "max_gap_s must be"),
            (WEATHER, "channels=[]", "no channels"),
            (
                WEATHER,
                "channels=[{name='rain (mm)',unit='',interpolation='hold'}]",
                "needs a unit",
            ),
            (WEATHER, "colour='red'", "unknown field"),
            (&swapped, "", "line 7: time '2026-03-29T00:30' is not later"),
            (&words, "", "line 5: channel 'rain' has 'wet', not a number"),
            (&short, "", "record 1"),
        ] {
            let error = run(text, changes).unwrap_err();
            assert!(error.contains(expected), "{changes}: {error}");
        }
    }
}
