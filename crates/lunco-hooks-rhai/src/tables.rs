//! Row formats for scripts: CSV through the `csv` crate and JSON Lines through
//! `serde_json`. Text in, plain Rhai values out, and back. Every malformed row
//! is an error naming its line; no row is skipped.
use rhai::{Array, Dynamic, EvalAltResult, Map};

fn fail(message: String) -> Box<EvalAltResult> {
    Box::new(EvalAltResult::ErrorRuntime(
        Dynamic::from(message),
        rhai::Position::NONE,
    ))
}

/// The line a CSV error points at, when it has a position.
fn csv_error(error: &csv::Error) -> String {
    let line = error.position().map(|position| position.line());
    match (line, error.kind()) {
        (
            Some(line),
            csv::ErrorKind::UnequalLengths {
                expected_len, len, ..
            },
        ) => {
            format!("CSV line {line}: {len} fields, but the header has {expected_len}")
        }
        (Some(line), _) => format!("CSV line {line}: {error}"),
        (None, _) => format!("CSV: {error}"),
    }
}

struct CsvOptions {
    delimiter: u8,
    header: bool,
}

fn csv_options(options: &Map) -> Result<CsvOptions, Box<EvalAltResult>> {
    let mut parsed = CsvOptions {
        delimiter: b',',
        header: true,
    };
    for (key, value) in options {
        match key.as_str() {
            "delimiter" => {
                let text = value
                    .clone()
                    .into_string()
                    .map_err(|_| fail("CSV `delimiter` must be a one-character string".into()))?;
                parsed.delimiter = match text.as_bytes() {
                    [byte] if byte.is_ascii() && *byte != b'"' && *byte != b'\n' => *byte,
                    _ => {
                        return Err(fail(format!(
                            "CSV `delimiter` must be one ASCII character other than a quote or newline, not `{text}`"
                        )));
                    }
                };
            }
            "header" => {
                parsed.header = value
                    .as_bool()
                    .map_err(|_| fail("CSV `header` must be true or false".into()))?;
            }
            other => {
                return Err(fail(format!(
                    "unknown CSV option `{other}` (use `delimiter` or `header`)"
                )));
            }
        }
    }
    Ok(parsed)
}

/// `parse_csv(text)` / `parse_csv(text, #{ delimiter, header })`: with a
/// header (the default) an array of maps from column name to text; without
/// one, an array of arrays of text. Fields stay text: a script converts them.
fn parse_csv(text: &str, options: &Map) -> Result<Array, Box<EvalAltResult>> {
    let options = csv_options(options)?;
    let mut reader = csv::ReaderBuilder::new()
        .delimiter(options.delimiter)
        .has_headers(options.header)
        .from_reader(text.as_bytes());
    let mut rows = Array::new();
    if !options.header {
        for record in reader.records() {
            let record = record.map_err(|error| fail(csv_error(&error)))?;
            rows.push(Dynamic::from_array(
                record
                    .iter()
                    .map(|field| Dynamic::from(field.to_owned()))
                    .collect(),
            ));
        }
        return Ok(rows);
    }
    let header = reader
        .headers()
        .map_err(|error| fail(csv_error(&error)))?
        .clone();
    if header.is_empty() || (header.len() == 1 && header[0].is_empty()) {
        return Err(fail("CSV has no header row".into()));
    }
    for (index, name) in header.iter().enumerate() {
        if name.is_empty() {
            return Err(fail(format!("CSV header column {} has no name", index + 1)));
        }
        if header.iter().take(index).any(|earlier| earlier == name) {
            return Err(fail(format!("CSV header names `{name}` twice")));
        }
    }
    for record in reader.records() {
        let record = record.map_err(|error| fail(csv_error(&error)))?;
        let row: Map = header
            .iter()
            .zip(record.iter())
            .map(|(name, field)| (name.into(), Dynamic::from(field.to_owned())))
            .collect();
        rows.push(Dynamic::from_map(row));
    }
    Ok(rows)
}

/// One CSV field: text as is, a number or boolean in its Rhai spelling, unit
/// as an empty field. A map or array has no CSV spelling.
fn csv_field(value: &Dynamic, row: usize, column: &str) -> Result<String, Box<EvalAltResult>> {
    if value.is_unit() {
        Ok(String::new())
    } else if value.is_string() || value.is_int() || value.is_float() || value.is_bool() {
        Ok(value.to_string())
    } else {
        Err(fail(format!(
            "row {row} column `{column}` is a {}, which has no CSV spelling",
            value.type_name()
        )))
    }
}

/// `to_csv(rows, columns)`: a header of `columns`, then one line per map in
/// `rows`, its fields in column order, quoted where needed. A missing column
/// is an error; a key not listed in `columns` is an error too, so no value is
/// dropped unseen.
fn to_csv(rows: Array, columns: Array) -> Result<String, Box<EvalAltResult>> {
    let columns: Vec<String> = columns
        .into_iter()
        .map(|column| {
            column
                .into_string()
                .map_err(|kind| fail(format!("CSV column names must be strings, not {kind}")))
        })
        .collect::<Result<_, _>>()?;
    if columns.is_empty() {
        return Err(fail("CSV needs at least one column".into()));
    }
    let mut writer = csv::Writer::from_writer(Vec::new());
    let write_error = |error: csv::Error| fail(format!("CSV: {error}"));
    writer.write_record(&columns).map_err(write_error)?;
    for (index, row) in rows.into_iter().enumerate() {
        let row_number = index + 1;
        let row = row
            .try_cast::<Map>()
            .ok_or_else(|| fail(format!("CSV row {row_number} is not a map")))?;
        if let Some(extra) = row
            .keys()
            .find(|key| !columns.iter().any(|c| c == key.as_str()))
        {
            return Err(fail(format!(
                "CSV row {row_number} has `{extra}`, which is not one of the columns"
            )));
        }
        let fields = columns
            .iter()
            .map(|column| match row.get(column.as_str()) {
                Some(value) => csv_field(value, row_number, column),
                None => Err(fail(format!("CSV row {row_number} has no `{column}`"))),
            })
            .collect::<Result<Vec<_>, _>>()?;
        writer.write_record(&fields).map_err(write_error)?;
    }
    let bytes = writer
        .into_inner()
        .map_err(|error| fail(format!("CSV: {}", error.error())))?;
    String::from_utf8(bytes).map_err(|_| fail("CSV output is not UTF-8".into()))
}

/// `parse_jsonl(text)`: one value per line. A final newline is allowed; an
/// empty line anywhere else, or a line that is not JSON, is an error naming it.
fn parse_jsonl(text: &str) -> Result<Array, Box<EvalAltResult>> {
    let body = text.strip_suffix('\n').unwrap_or(text);
    if body.is_empty() {
        return Ok(Array::new());
    }
    body.split('\n')
        .enumerate()
        .map(|(index, line)| {
            let line_number = index + 1;
            let line = line.strip_suffix('\r').unwrap_or(line);
            if line.trim().is_empty() {
                return Err(fail(format!("JSONL line {line_number} is empty")));
            }
            crate::parse_json(line).map_err(|error| {
                fail(format!(
                    "JSONL line {line_number}: {}",
                    error.to_string().trim()
                ))
            })
        })
        .collect()
}

/// `to_jsonl(values)`: each value as one compact JSON line, newline-terminated.
fn to_jsonl(values: Array) -> Result<String, Box<EvalAltResult>> {
    let mut text = String::new();
    for (index, value) in values.iter().enumerate() {
        let json = rhai::serde::from_dynamic::<serde_json::Value>(value)
            .map_err(|error| fail(format!("JSONL value {}: {error}", index + 1)))?;
        text.push_str(&json.to_string());
        text.push('\n');
    }
    Ok(text)
}

pub(crate) fn register_table_functions(engine: &mut rhai::Engine) {
    engine.register_fn("parse_csv", |text: &str| parse_csv(text, &Map::new()));
    engine.register_fn("parse_csv", |text: &str, options: Map| {
        parse_csv(text, &options)
    });
    engine.register_fn("to_csv", to_csv);
    engine.register_fn("parse_jsonl", parse_jsonl);
    engine.register_fn("to_jsonl", to_jsonl);
}
