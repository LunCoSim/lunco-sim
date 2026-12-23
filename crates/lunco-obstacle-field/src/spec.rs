//! The tunable knobs — `ObstacleFieldSpec` and its distribution parameters.
//!
//! A spec is the single source of truth for a field: the same `(spec, seed)`
//! always produces the same field, so networking replicates the spec rather than
//! the generated geometry, and an experiment sweep just varies these numbers.

use bevy::prelude::*;
use bevy::reflect::GetPath;
use serde::{Deserialize, Serialize};

/// A size distribution in metres (rock radius / crater rim radius).
///
/// By default sizes are log-normal: `mode` is the most-likely value and `sigma`
/// the spread in log-space (0 → always `mode`), clamped to `[min, max]`.
///
/// With a positive `exponent` the sizes instead follow a truncated cumulative
/// power law, N(>D) ∝ D^-exponent on `[min, max]`, and `mode`/`sigma` are
/// unused. Measured lunar rock and small-crater populations keep rising toward
/// small sizes, which a log-normal cannot reproduce below its mode; cumulative
/// exponents of roughly 2–3 are typical for rocks and should be calibrated
/// against counts from the site's own imagery.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, Reflect)]
pub struct SizeDist {
    pub min: f32,
    pub max: f32,
    pub mode: f32,
    pub sigma: f32,
    /// Cumulative power-law exponent; zero selects the log-normal.
    #[serde(default)]
    pub exponent: f32,
}

impl SizeDist {
    pub const fn new(min: f32, mode: f32, max: f32, sigma: f32) -> Self {
        Self {
            min,
            max,
            mode,
            sigma,
            exponent: 0.0,
        }
    }

    /// A truncated cumulative power law N(>D) ∝ D^-exponent on `[min, max]`.
    pub const fn power_law(min: f32, max: f32, exponent: f32) -> Self {
        Self {
            min,
            max,
            mode: min,
            sigma: 0.0,
            exponent,
        }
    }

    /// The same distribution with a cumulative power-law exponent; zero keeps
    /// the log-normal.
    pub const fn with_exponent(mut self, exponent: f32) -> Self {
        self.exponent = exponent;
        self
    }
}

/// Spatial placement pattern.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, Reflect)]
pub enum Pattern {
    /// Independent uniform random positions. Cheapest; objects can overlap.
    Uniform,
    /// Blue-noise (Bridson Poisson-disk) — evenly spaced, no two closer than
    /// `min_spacing` metres. Realistic boulder scatter, but count is bounded by
    /// how many fit, so it may under-fill a high requested density.
    PoissonDisk { min_spacing: f32 },
    /// `clusters` Gaussian blobs of `spread` metres std-dev — debris fields,
    /// rubble piles, ejecta concentrations.
    Clustered { clusters: u32, spread: f32 },
}

/// Crater layer: depressions stamped directly into the generated heightfield.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, Reflect)]
pub struct CraterLayer {
    pub enabled: bool,
    /// Expected count per hectare (10 000 m²).
    pub density: f32,
    /// Rim radius distribution.
    pub size: SizeDist,
    /// Bowl depth as a fraction of rim radius.
    pub depth_ratio: f32,
    /// Raised rim lip height as a fraction of bowl depth.
    pub rim_height_ratio: f32,
}

/// Rock layer: obstacles placed on the surface (static decoration + a pushable
/// fraction).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, Reflect)]
pub struct RockLayer {
    pub enabled: bool,
    /// Expected count per hectare (10 000 m²).
    pub density: f32,
    /// Rock radius distribution.
    pub size: SizeDist,
    /// Fraction `[0,1]` spawned as interactive (pushable, networked) bodies; the
    /// rest are static collidable decoration.
    pub dynamic_fraction: f32,
}

/// Full description of a procedural obstacle field. The `Resource` the app
/// tunes and the experiment sweep varies.
#[derive(Resource, Clone, Debug, Serialize, Deserialize, Reflect)]
#[reflect(Resource)]
pub struct ObstacleFieldSpec {
    /// Master seed — combined with per-layer salts for reproducibility.
    pub seed: u64,
    /// Half-extent in metres; the field covers `[-h, h]` in X and Z.
    pub region_half_extent: f32,
    /// Heightfield resolution (samples per side) for both collider and visual mesh.
    pub grid_resolution: u32,
    pub pattern: Pattern,
    pub craters: CraterLayer,
    pub rocks: RockLayer,
}

impl ObstacleFieldSpec {
    /// Side length of the square region in metres.
    pub fn region_size(&self) -> f32 {
        self.region_half_extent * 2.0
    }

    /// Set one value from its text. `field` is its path, such as
    /// `craters.size.min`; `pattern` takes the name of a pattern, which starts
    /// with its usual parameters. Each size range stays ordered around its mode.
    pub fn set_field(&mut self, field: &str, text: &str) -> Result<(), String> {
        let unusable = |kind: &str| format!("{field} must be {kind}, not `{text}`");
        if field == "pattern" {
            self.pattern = match text {
                "Uniform" => Pattern::Uniform,
                "PoissonDisk" => Pattern::PoissonDisk { min_spacing: 3.0 },
                "Clustered" => Pattern::Clustered {
                    clusters: 8,
                    spread: 25.0,
                },
                _ => return Err(unusable("Uniform, PoissonDisk or Clustered")),
            };
            return Ok(());
        }
        let target = self
            .reflect_path_mut(field)
            .map_err(|_| format!("the obstacle field has no setting `{field}`"))?;
        if let Some(value) = target.try_downcast_mut::<f32>() {
            *value = text
                .parse()
                .ok()
                .filter(|value: &f32| value.is_finite() && *value >= 0.0)
                .ok_or_else(|| unusable("a number of zero or more"))?;
        } else if let Some(value) = target.try_downcast_mut::<bool>() {
            *value = text.parse().map_err(|_| unusable("true or false"))?;
        } else if let Some(value) = target.try_downcast_mut::<u32>() {
            *value = text.parse().map_err(|_| unusable("a whole number"))?;
        } else if let Some(value) = target.try_downcast_mut::<u64>() {
            *value = text.parse().map_err(|_| unusable("a whole number"))?;
        } else {
            return Err(format!("`{field}` is a group of settings, not one"));
        }
        for size in [&mut self.craters.size, &mut self.rocks.size] {
            size.min = size.min.min(size.mode);
            size.max = size.max.max(size.mode);
        }
        Ok(())
    }

    /// Region area in m².
    pub fn region_area(&self) -> f32 {
        let s = self.region_size();
        s * s
    }

    /// Expected object count for a per-hectare `density` over this region.
    pub fn count_for_density(&self, density_per_hectare: f32) -> usize {
        ((density_per_hectare * self.region_area()) / 10_000.0)
            .round()
            .max(0.0) as usize
    }
}

impl Default for ObstacleFieldSpec {
    fn default() -> Self {
        // A ~400 m driveable test arena centred on the rover spawn (rovers sit
        // within ±15 m of the origin). Densities are deliberately gentle for the
        // pre-streaming phase: ~80 craters + ~480 rocks.
        Self {
            seed: 0xC0FFEE,
            region_half_extent: 200.0,
            grid_resolution: 401,
            pattern: Pattern::PoissonDisk { min_spacing: 3.0 },
            craters: CraterLayer {
                enabled: true,
                density: 5.0,
                size: SizeDist::new(2.0, 4.0, 12.0, 0.5),
                // Fresh simple-crater proportions: d/D ≈ 0.2 (depth = 0.4·r) and
                // rim/D ≈ 0.036 (rim = 0.18 × depth) — measured lunar values.
                depth_ratio: 0.4,
                rim_height_ratio: 0.18,
            },
            rocks: RockLayer {
                enabled: true,
                density: 30.0,
                size: SizeDist::new(0.2, 0.5, 2.5, 0.6),
                dynamic_fraction: 0.05,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_setting_is_read_as_its_own_type() {
        let mut spec = ObstacleFieldSpec::default();
        spec.set_field("craters.density", "12.5").unwrap();
        spec.set_field("rocks.enabled", "false").unwrap();
        spec.set_field("grid_resolution", "129").unwrap();
        spec.set_field("pattern", "Clustered").unwrap();
        spec.set_field("pattern.spread", "40").unwrap();
        assert_eq!(spec.craters.density, 12.5);
        assert!(!spec.rocks.enabled);
        assert_eq!(spec.grid_resolution, 129);
        assert!(
            matches!(spec.pattern, Pattern::Clustered { clusters: 8, spread } if spread == 40.0)
        );
        spec.set_field("craters.size.min", "9").unwrap();
        assert_eq!(spec.craters.size.min, spec.craters.size.mode);
    }

    #[test]
    fn unusable_settings_are_refused() {
        let mut spec = ObstacleFieldSpec::default();
        for (field, text) in [
            ("craters.density", "NaN"),
            ("craters.density", "-1"),
            ("grid_resolution", "1.5"),
            ("pattern", "Spiral"),
            ("pattern.spread", "4"),
            ("craters", "1"),
            ("depth", "1"),
        ] {
            assert!(spec.set_field(field, text).is_err(), "{field} = {text}");
        }
    }
}
