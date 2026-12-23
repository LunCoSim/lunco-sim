//! `period_totals(samples, options)`: totals of timestamped samples over equal
//! UTC periods, by the same rules as a `timeseries` recipe with `totals`.

use lunco_assets_datasets::totals::{PeriodTotal, Periods, TotalOf};
use rhai::{Array, Dynamic, Engine, EvalAltResult, Map, serde::from_dynamic};

fn period_totals(samples: Array, mut options: Map) -> Result<Array, String> {
    let mut take = |name: &str| {
        options
            .remove(name)
            .ok_or_else(|| format!("the options need `{name}`"))
    };
    let field = |name: &str| {
        let name = name.to_owned();
        move |error: Box<EvalAltResult>| format!("`{name}`: {error}")
    };
    let of: TotalOf = from_dynamic(&take("of")?).map_err(field("of"))?;
    let max_gap_s: f64 = from_dynamic(&take("max_gap_s")?).map_err(field("max_gap_s"))?;
    let unit: String = from_dynamic(&take("unit")?).map_err(field("unit"))?;
    let periods: Periods =
        from_dynamic(&Dynamic::from_map(options)).map_err(|error| error.to_string())?;
    let samples = samples
        .iter()
        .enumerate()
        .map(|(index, sample)| {
            from_dynamic::<(f64, Option<f64>)>(sample)
                .map_err(|_| format!("sample {index} is not `[unix_s, value]`"))
        })
        .collect::<Result<Vec<_>, String>>()?;
    let totals = periods.totals(of, max_gap_s, &samples)?;
    Ok(totals.iter().map(|total| map(total, &unit)).collect())
}

fn map(period: &PeriodTotal, unit: &str) -> Dynamic {
    let mut map = Map::new();
    map.insert("start_unix_s".into(), period.start_unix_s.into());
    map.insert("end_unix_s".into(), period.end_unix_s.into());
    map.insert(
        "total".into(),
        period.total.map_or(Dynamic::UNIT, Dynamic::from_float),
    );
    map.insert("unit".into(), unit.into());
    map.insert("coverage".into(), period.coverage.into());
    map.insert("resets".into(), i64::from(period.resets).into());
    map.insert("complete".into(), period.complete.into());
    map.into()
}

pub(super) fn register(engine: &mut Engine) {
    engine.register_fn(
        "period_totals",
        |samples: Array, options: Map| -> Result<Array, Box<EvalAltResult>> {
            period_totals(samples, options)
                .map_err(|error| format!("period_totals: {error}").into())
        },
    );
}
