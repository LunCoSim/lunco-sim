//! `kind = "dem_merge"`: fill the voids of one prepared height map from others.
//!
//! Every input is the output of an earlier `dem` step on the same grid, so
//! projection, datum and resolution are already settled. The step's `input` is
//! the best map and keeps its measured samples; `fill_from` lists the maps that
//! take over where it has none, best first. Within `feather_m` of its last
//! measured sample a map fades into the ones behind it, so no step is left at
//! the seam. Two maps joined while the scene runs, one beside the other, are
//! the terrain layer's `regionalDemSource` instead.

use crate::process::{
    HEIGHTMAP, ProcessControl, number, repair_dem_voids, tiff_io_err, write_heightmap,
};
use lunco_assets_datasets::ProcessConfig;
use lunco_geotiff::GeoTransform;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
};

fn invalid(message: impl Into<String>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, message.into())
}

pub(crate) struct HeightMap {
    id: String,
    pub(crate) samples: Vec<f64>,
    pub(crate) side: usize,
    pub(crate) geo: GeoTransform,
}

pub(crate) fn read(id: &str, path: &Path) -> std::io::Result<HeightMap> {
    let file = if path.is_dir() {
        path.join(HEIGHTMAP)
    } else {
        path.to_path_buf()
    };
    let named = |error: String| invalid(format!("height map '{id}': {error}"));
    let (width, height, samples) = lunco_geotiff::decode_gray_f64(std::fs::File::open(&file)?)
        .map_err(|e| named(e.to_string()))?;
    if width != height || width < 2 {
        return Err(named(format!("{width} x {height} is not a square grid")));
    }
    let mut decoder =
        tiff::decoder::Decoder::new(std::fs::File::open(&file)?).map_err(tiff_io_err)?;
    let geo = lunco_geotiff::read_geo_tags(&mut decoder).map_err(|e| named(e.to_string()))?;
    Ok(HeightMap {
        id: id.to_owned(),
        samples,
        side: width,
        geo,
    })
}

/// Squared distance, in samples, of each node to the nearest void of `samples`;
/// infinite when there is none. Exact: the lower envelope of parabolas, along
/// the rows and then the columns (Felzenszwalb and Huttenlocher, 2012).
fn distance_to_void_squared(
    samples: &[f64],
    side: usize,
    control: &ProcessControl,
) -> std::io::Result<Vec<f64>> {
    let mut field: Vec<f64> = samples
        .iter()
        .map(|v| if v.is_finite() { f64::INFINITY } else { 0.0 })
        .collect();
    let mut line = vec![0.0; side];
    let mut apex = Vec::with_capacity(side);
    let mut from = Vec::with_capacity(side);
    for (step, stride) in [(1, side), (side, 1)] {
        for start in 0..side {
            control.check()?;
            let at = |i: usize| start * stride + i * step;
            for (i, value) in line.iter_mut().enumerate() {
                *value = field[at(i)];
            }
            apex.clear();
            from.clear();
            for (q, &height) in line.iter().enumerate().filter(|(_, h)| h.is_finite()) {
                let mut begin = f64::NEG_INFINITY;
                while let Some(&p) = apex.last() {
                    let (a, b): (usize, usize) = (p, q);
                    let (af, bf) = (a as f64, b as f64);
                    begin = ((height + bf * bf) - (line[a] + af * af)) / (2.0 * (bf - af));
                    if from.last().is_some_and(|&edge| begin <= edge) {
                        apex.pop();
                        from.pop();
                        begin = f64::NEG_INFINITY;
                    } else {
                        break;
                    }
                }
                apex.push(q);
                from.push(begin);
            }
            if apex.is_empty() {
                continue;
            }
            let mut k = 0;
            for i in 0..side {
                while k + 1 < apex.len() && from[k + 1] < i as f64 {
                    k += 1;
                }
                let along = i as f64 - apex[k] as f64;
                field[at(i)] = along * along + line[apex[k]];
            }
        }
    }
    Ok(field)
}

/// Lay `top` over `below`. Returns how many nodes came from `below` alone, and
/// the mean and RMS of `below - top` where both have a value.
fn lay_over(
    top: &[f64],
    below: &mut [f64],
    side: usize,
    feather: f64,
    control: &ProcessControl,
) -> std::io::Result<(usize, Option<(f64, f64)>)> {
    let distance = distance_to_void_squared(top, side, control)?;
    let (mut taken, mut both, mut sum, mut squares) = (0usize, 0usize, 0.0, 0.0);
    for ((&high, low), distance) in top.iter().zip(below).zip(distance) {
        if !high.is_finite() {
            taken += usize::from(low.is_finite());
            continue;
        }
        if !low.is_finite() {
            *low = high;
            continue;
        }
        let difference = *low - high;
        both += 1;
        sum += difference;
        squares += difference * difference;
        let t = if feather > 0.0 {
            (distance.sqrt() / feather).min(1.0)
        } else {
            1.0
        };
        // At full weight the measured sample is copied, not recomputed.
        *low = if t >= 1.0 {
            high
        } else {
            high + difference * (1.0 - t * t * (3.0 - 2.0 * t))
        };
    }
    let agreement = (both > 0).then(|| (sum / both as f64, (squares / both as f64).sqrt()));
    Ok((taken, agreement))
}

pub(crate) fn process(
    input: &Path,
    output: &Path,
    config: &ProcessConfig,
    values: &BTreeMap<String, PathBuf>,
    control: &ProcessControl,
) -> std::io::Result<()> {
    let feather_m = match config.parameters.get("feather_m") {
        None => 0.0,
        Some(value) => number(value)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .ok_or_else(|| invalid("dem_merge feather_m must be a distance in metres"))?,
    };
    let ids = config
        .parameters
        .get("fill_from")
        .and_then(toml::Value::as_array)
        .and_then(|ids| {
            ids.iter()
                .map(toml::Value::as_str)
                .collect::<Option<Vec<_>>>()
        })
        .filter(|ids| !ids.is_empty())
        .ok_or_else(|| invalid("dem_merge requires fill_from, a list of dem steps"))?;
    let mut maps = vec![read("input", input)?];
    for id in ids {
        control.check()?;
        let path = values
            .get(id)
            .ok_or_else(|| invalid(format!("unknown dem_merge input '{id}'")))?;
        maps.push(read(id, path)?);
    }
    let (side, geo) = (maps[0].side, maps[0].geo);
    if let Some(other) = maps.iter().find(|m| m.side != side || m.geo != geo) {
        return Err(invalid(format!(
            "dem_merge input '{}' is on another grid: give every dem step the same centre, \
             window_m, target_resolution, output_projection and frame",
            other.id
        )));
    }
    let Some(last) = maps.pop() else {
        return Err(invalid("dem_merge has no input"));
    };
    let (mut merged, mut below) = (last.samples, last.id);
    for map in maps.into_iter().rev() {
        let (taken, agreement) = lay_over(
            &map.samples,
            &mut merged,
            side,
            feather_m / geo.pixel_size_m,
            control,
        )?;
        let share = 100.0 * taken as f64 / merged.len() as f64;
        match agreement {
            Some((mean, rms)) => println!(
                "    '{below}' fills {share:.1}% under '{}'; where both measure, it is {mean:+.2} m \
                 higher on average (RMS {rms:.2} m)",
                map.id
            ),
            None => println!(
                "    '{below}' fills {share:.1}% under '{}'; they share no measured ground",
                map.id
            ),
        }
        below = map.id;
    }
    repair_dem_voids(&mut merged, side, "dem_merge", control)?;
    write_heightmap(output, &merged, side, &geo)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIDE: usize = 21;

    fn geo() -> GeoTransform {
        GeoTransform::centred_square(200.0, SIDE, 1_737_400.0, -85.0, 30.0)
            .with_frame(lunco_geotiff::GeoFrame::MoonMe)
    }

    /// Measured west of `edge`, void east of it.
    fn strip(edge: usize, height: f64) -> Vec<f64> {
        (0..SIDE * SIDE)
            .map(|i| if i % SIDE < edge { height } else { f64::NAN })
            .collect()
    }

    fn merge(
        dir: &Path,
        maps: &[(&str, Vec<f64>, GeoTransform)],
        extra: &str,
    ) -> std::io::Result<Vec<f64>> {
        let mut values = BTreeMap::new();
        for (id, samples, geo) in maps {
            write_heightmap(&dir.join(id), samples, SIDE, geo)?;
            values.insert((*id).to_owned(), dir.join(id));
        }
        let others: Vec<_> = maps[1..].iter().map(|m| format!("'{}'", m.0)).collect();
        let config: ProcessConfig = toml::from_str(&format!(
            "kind = 'dem_merge'\noutput = 'out'\nfill_from = [{}]\n{extra}",
            others.join(", ")
        ))
        .map_err(|e| invalid(e.to_string()))?;
        let out = dir.join("out");
        process(
            &dir.join(maps[0].0),
            &out,
            &config,
            &values,
            &ProcessControl::unrestricted(),
        )?;
        let merged = read("out", &out)?;
        assert_eq!(merged.geo, geo());
        Ok(merged.samples)
    }

    #[test]
    fn distance_matches_a_direct_search() {
        let mut samples = vec![1.0; SIDE * SIDE];
        for i in [0, 47, 48, 200, 333, 440] {
            samples[i] = f64::NAN;
        }
        let found =
            distance_to_void_squared(&samples, SIDE, &ProcessControl::unrestricted()).unwrap();
        for (i, &got) in found.iter().enumerate() {
            let expected = (0..samples.len())
                .filter(|&j| samples[j].is_nan())
                .map(|j| {
                    let dx = (i % SIDE).abs_diff(j % SIDE);
                    let dy = (i / SIDE).abs_diff(j / SIDE);
                    (dx * dx + dy * dy) as f64
                })
                .fold(f64::INFINITY, f64::min);
            assert_eq!(got, expected, "node {i}");
        }
        let whole = vec![1.0; SIDE * SIDE];
        let none = distance_to_void_squared(&whole, SIDE, &ProcessControl::unrestricted()).unwrap();
        assert!(none.iter().all(|d| d.is_infinite()));
    }

    #[test]
    fn best_map_wins_and_voids_fall_through_in_order() {
        let dir = tempfile::tempdir().unwrap();
        let maps = [
            ("near", strip(6, 1.0), geo()),
            ("middle", strip(12, 2.0), geo()),
            ("far", vec![3.0; SIDE * SIDE], geo()),
        ];
        let merged = merge(dir.path(), &maps, "").unwrap();
        for (i, height) in merged.iter().enumerate() {
            let expected = match i % SIDE {
                0..=5 => 1.0,
                6..=11 => 2.0,
                _ => 3.0,
            };
            assert_eq!(*height, expected, "node {i}");
        }
    }

    #[test]
    fn feather_leaves_no_step_and_keeps_samples_beyond_it() {
        let dir = tempfile::tempdir().unwrap();
        let maps = [
            ("near", strip(12, 1.0), geo()),
            ("far", vec![2.0; SIDE * SIDE], geo()),
        ];
        // 60 m over nodes 10 m apart: six nodes.
        let merged = merge(dir.path(), &maps, "feather_m = 60").unwrap();
        let row = &merged[..SIDE];
        assert!(row[..7].iter().all(|h| *h == 1.0), "{row:?}");
        assert!(row[12..].iter().all(|h| *h == 2.0), "{row:?}");
        let steps = row.windows(2).map(|w| w[1] - w[0]);
        assert!(steps.clone().all(|s| (0.0..0.3).contains(&s)), "{row:?}");
    }

    #[test]
    fn unusable_input_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let refuse = |second: Vec<f64>, geo_2: GeoTransform, extra: &str| {
            let maps = [("near", strip(6, 1.0), geo()), ("far", second, geo_2)];
            merge(dir.path(), &maps, extra).unwrap_err().to_string()
        };
        let whole = vec![3.0; SIDE * SIDE];
        let moved = GeoTransform::centred_square(200.0, SIDE, 1_737_400.0, -85.0, 31.0)
            .with_frame(lunco_geotiff::GeoFrame::MoonMe);
        assert!(refuse(whole.clone(), moved, "").contains("another grid"));
        assert!(refuse(whole, geo(), "feather_m = -1.0").contains("feather_m"));
        // Ground that no map measured is not invented.
        assert!(refuse(strip(9, 2.0), geo(), "").contains("no data"));
    }
}
