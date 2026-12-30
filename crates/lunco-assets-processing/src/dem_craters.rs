//! `kind = "dem_craters"`: add craters to a height map too coarse to show them.
//!
//! An 80 m altimeter map has no crater under about 100 m, so ground taken from
//! it looks like dough beside a 4 m map. This step adds craters of the missing
//! sizes: invented ones, as many as old lunar ground carries. Put it between the
//! coarse `dem` and a `dem_merge`, so that measured ground laid over it keeps its
//! real craters only. Craters finer than the grid are the scene's `fine_craters`.

use crate::dem_merge::read;
use crate::process::{ProcessControl, number, write_heightmap};
use lunco_assets_datasets::ProcessConfig;
use lunco_terrain_core::{Crater, Craters};
use rand::{RngExt, SeedableRng};
use std::path::Path;

fn invalid(message: impl Into<String>) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidInput, message.into())
}

/// Old lunar ground loses small craters as fast as it gains them once it carries
/// about `0.08 / D²` wider than `D` metres in a square metre. The square is well
/// established (Minton et al., 2019); the factor is approximate, and measured
/// ground often lies below it (Xiao and Werner, 2015), hence `crater_share`.
const EQUILIBRIUM: f64 = 0.08;
/// Fresh bowl depth over radius, and rim height over depth, of a simple crater.
const DEPTH_RATIO: f64 = 0.4;
const RIM_RATIO: f64 = 0.18;

/// Craters of `min` to `max` metres radius over a square of half-width `half`,
/// at `share` of the equilibrium density.
fn population(half: f64, [min, max]: [f64; 2], share: f64, seed: u64) -> Vec<Crater> {
    let above = |radius: f64| share * EQUILIBRIUM / (4.0 * radius * radius);
    let count = ((above(min) - above(max)) * 4.0 * half * half).round() as usize;
    let mut rng = rand_chacha::ChaCha8Rng::seed_from_u64(seed);
    let kept = 1.0 - (min / max) * (min / max);
    (0..count)
        .map(|_| {
            let [x, z, size, age]: [f64; 4] = rng.random();
            // Craters soften slowly and are erased late, so most are old. The
            // exponent makes the ground as rough as a 4 m map of old highland.
            let age = libm::pow(age, 0.35);
            let radius = min / libm::sqrt(1.0 - size * kept);
            Crater {
                center: [(2.0 * x - 1.0) * half, (2.0 * z - 1.0) * half],
                ..Crater::weathered(radius, age, DEPTH_RATIO, RIM_RATIO)
            }
        })
        .collect()
}

pub(crate) fn process(
    input: &Path,
    output: &Path,
    config: &ProcessConfig,
    control: &ProcessControl,
) -> std::io::Result<()> {
    let mut map = read("input", input)?;
    let step = map.geo.pixel_size_m;
    let half = 0.5 * map.geo.extent_m(map.side);
    let radii = config
        .parameters
        .get("crater_radius_m")
        .and_then(toml::Value::as_array)
        .and_then(|pair| pair.iter().map(number).collect::<Option<Vec<_>>>())
        .and_then(|pair| <[f64; 2]>::try_from(pair).ok())
        .filter(|[min, max]| 2.0 * step <= *min && min < max && *max <= half)
        .ok_or_else(|| {
            invalid(format!(
                "dem_craters requires crater_radius_m = [smallest, largest], from two grid steps \
                 ({:.1} m) to half the window ({half:.0} m)",
                2.0 * step
            ))
        })?;
    let share = match config.parameters.get("crater_share") {
        None => 0.5,
        Some(value) => number(value)
            .filter(|v| *v > 0.0 && *v <= 1.0)
            .ok_or_else(|| invalid("dem_craters crater_share must be in (0, 1]"))?,
    };
    let seed = config
        .parameters
        .get("seed")
        .and_then(toml::Value::as_integer)
        .and_then(|seed| u64::try_from(seed).ok())
        .ok_or_else(|| invalid("dem_craters requires a seed, a whole number from 0"))?;
    let craters = Craters::new(population(half, radii, share, seed));
    println!(
        "    added {} invented craters, {} to {} m in radius",
        craters.crater_count(),
        radii[0],
        radii[1]
    );
    for (row, heights) in map.samples.chunks_mut(map.side).enumerate() {
        control.check()?;
        // Row 0 is north, and +Z is south.
        let z = row as f64 * step - half;
        for (column, height) in heights.iter_mut().enumerate() {
            *height += craters.delta_at(column as f64 * step - half, z);
        }
    }
    write_heightmap(output, &map.samples, map.side, &map.geo)
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_geotiff::{GeoFrame, GeoTransform};

    #[test]
    fn population_follows_the_equilibrium_line() {
        let craters = population(4096.0, [14.0, 120.0], 0.5, 7);
        let wider = |d: f64| craters.iter().filter(|c| 2.0 * c.radius > d).count() as f64;
        let area = 8192.0 * 8192.0;
        for diameter in [28.0, 40.0, 60.0] {
            let expected = 0.5 * EQUILIBRIUM * area * (diameter as f64).powi(-2)
                - 0.5 * EQUILIBRIUM * area / (240.0 * 240.0);
            let got = wider(diameter);
            assert!(
                (got / expected - 1.0).abs() < 0.1,
                "{diameter}: {got} {expected}"
            );
        }
        assert!(craters.iter().all(|c| (14.0..=120.0).contains(&c.radius)));
    }

    fn run(dir: &Path, extra: &str) -> std::io::Result<Vec<f64>> {
        let geo = GeoTransform::centred_square(800.0, 201, 1_737_400.0, -85.0, 30.0)
            .with_frame(GeoFrame::MoonMe);
        write_heightmap(&dir.join("flat"), &vec![5.0; 201 * 201], 201, &geo)?;
        let config: ProcessConfig =
            toml::from_str(&format!("kind = 'dem_craters'\noutput = 'out'\n{extra}"))
                .map_err(|e| invalid(e.to_string()))?;
        process(
            &dir.join("flat"),
            &dir.join("out"),
            &config,
            &ProcessControl::unrestricted(),
        )?;
        let out = read("out", &dir.join("out"))?;
        assert_eq!(out.geo, geo);
        Ok(out.samples)
    }

    #[test]
    fn craters_repeat_for_a_seed_and_bad_parameters_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let recipe = "crater_radius_m = [14, 60]\nseed = 3";
        let first = run(dir.path(), recipe).unwrap();
        assert!(first.iter().any(|h| *h < 4.0) && first.iter().all(|h| h.is_finite()));
        assert_eq!(first, run(dir.path(), recipe).unwrap());
        assert_ne!(
            first,
            run(dir.path(), "crater_radius_m = [14, 60]\nseed = 4").unwrap()
        );
        for bad in [
            "seed = 3",
            "crater_radius_m = [14, 60]",
            "crater_radius_m = [2, 60]\nseed = 3",
            "crater_radius_m = [60, 14]\nseed = 3",
            "crater_radius_m = [14, 60]\nseed = 3\ncrater_share = 2",
        ] {
            assert!(run(dir.path(), bad).is_err(), "{bad}");
        }
    }
}
