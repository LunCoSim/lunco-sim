//! The air of a body: its parameters, and the light that it scatters.
//!
//! [`Air`] is the one owner of the parameters of an atmosphere: scale heights,
//! molecular (Rayleigh), aerosol (Mie) and ozone coefficients, and the height
//! where the air ends. The sky reads them here, and so does the haze between the
//! camera and what it sees, through [`SunlitAir`]. USD authors them on a `DomeLight` with
//! `LunCoAtmosphereAPI`; the radius of the planet belongs to the body registry.
//!
//! # Model
//!
//! A spherical shell with exponential air and aerosol densities and a triangular
//! ozone layer. A ray is marched once for single scattering of the Sun, and the
//! higher orders come from an isotropic table.
//!
//! - S. Hillaire, "A Scalable and Production Ready Sky and Atmosphere Rendering
//!   Technique", EGSR 2020: the multiple scattering table and the coefficients.
//! - E. Bruneton and F. Neyret, "Precomputed Atmospheric Scattering", EGSR 2008,
//!   and Bruneton's 2017 implementation: the mapping of the transmittance table.
//! - A. J. Preetham et al., "A Practical Analytic Model for Daylight", 1999: the
//!   definition of turbidity.
//! - A. Ångström, 1929: aerosol extinction goes with `wavelength^-exponent`.
//!
//! The three channels stand for 680, 550 and 440 nm. All values are `f64` and
//! per unit of solar illuminance outside the air, so an illuminance in lux gives
//! luminance in cd/m². Refraction, polarization, airglow and moonlight are not
//! part of the model.

use bevy::math::{DVec3, UVec2};
use bevy::prelude::{Component, Vec3};
use core::f64::consts::{PI, TAU};
use std::sync::Arc;

/// Wavelengths of the red, green and blue channel, nm.
const WAVELENGTHS_NM: DVec3 = DVec3::new(680.0, 550.0, 440.0);

/// Grid of the transmittance table: distance to the top, and height.
const TRANSMITTANCE_DISTANCES: usize = 256;
const TRANSMITTANCE_HEIGHTS: usize = 64;
const TRANSMITTANCE_STEPS: usize = 40;
/// Side of the multiple scattering table: Sun elevation, and height.
const MULTIPLE_SIDE: usize = 32;
const MULTIPLE_DIRECTIONS: usize = 64;
const MULTIPLE_STEPS: usize = 10;
/// Sun elevations for which the light of the sky on the ground is tabulated.
const GROUND_SUNS: usize = 32;
/// Steps of a ray on each side of its densest point. Against 800 steps the
/// error stays below 2.5 %.
const RAY_STEPS: usize = 32;

/// Parameters of a body's air. Lengths are metres, coefficients are per metre at
/// the datum.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Air {
    /// Height above the datum where the air ends.
    pub top_height_m: f64,
    /// Scattering coefficient of the gas.
    pub rayleigh_scattering_per_m: DVec3,
    pub rayleigh_scale_height_m: f64,
    /// Vertical optical depth of gas and aerosol over that of the gas alone, at
    /// 550 nm. 1 is air without aerosol.
    pub turbidity: f64,
    /// Ångström exponent of the aerosol extinction.
    pub aerosol_angstrom_exponent: f64,
    /// Scattered fraction of the light that the aerosol takes from a ray.
    pub aerosol_single_scattering_albedo: f64,
    pub aerosol_scale_height_m: f64,
    /// Mean cosine of the scattering angle of the aerosol.
    pub aerosol_asymmetry: f64,
    /// Absorption coefficient at the centre of the ozone layer.
    pub ozone_absorption_per_m: DVec3,
    pub ozone_centre_m: f64,
    /// Distance from the centre at which the ozone density reaches zero.
    pub ozone_half_width_m: f64,
    /// Diffuse reflectance of the ground below the air.
    pub ground_albedo: DVec3,
}

/// An [`Air`] parameter outside its range.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AirError {
    pub parameter: &'static str,
    pub expected: &'static str,
}

impl core::fmt::Display for AirError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(
            f,
            "air parameter `{}` must be {}",
            self.parameter, self.expected
        )
    }
}

/// Densities at a height, relative to those that the coefficients refer to.
#[derive(Clone, Copy, Debug)]
struct Density {
    gas: f64,
    aerosol: f64,
    ozone: f64,
}

impl Air {
    /// Refuse parameters that describe no air.
    pub fn validate(&self) -> Result<(), AirError> {
        let checks = [
            ("topHeight", "positive", self.top_height_m > 0.0),
            (
                "rayleighScattering",
                "positive in every channel",
                self.rayleigh_scattering_per_m.min_element() > 0.0,
            ),
            (
                "rayleighScaleHeight",
                "positive",
                self.rayleigh_scale_height_m > 0.0,
            ),
            ("turbidity", "at least 1", self.turbidity >= 1.0),
            (
                "aerosolAngstromExponent",
                "finite",
                self.aerosol_angstrom_exponent.is_finite(),
            ),
            (
                "aerosolSingleScatteringAlbedo",
                "between 0 and 1",
                (0.0..=1.0).contains(&self.aerosol_single_scattering_albedo),
            ),
            (
                "aerosolScaleHeight",
                "positive",
                self.aerosol_scale_height_m > 0.0,
            ),
            (
                "aerosolAsymmetry",
                "greater than -1 and less than 1",
                self.aerosol_asymmetry.abs() < 1.0,
            ),
            (
                "ozoneAbsorption",
                "zero or positive",
                self.ozone_absorption_per_m.min_element() >= 0.0,
            ),
            ("ozoneCentre", "finite", self.ozone_centre_m.is_finite()),
            ("ozoneHalfWidth", "positive", self.ozone_half_width_m > 0.0),
            (
                "groundAlbedo",
                "between 0 and 1 in every channel",
                self.ground_albedo.min_element() >= 0.0 && self.ground_albedo.max_element() <= 1.0,
            ),
        ];
        let finite = self.top_height_m.is_finite()
            && self.rayleigh_scattering_per_m.is_finite()
            && self.rayleigh_scale_height_m.is_finite()
            && self.turbidity.is_finite()
            && self.aerosol_scale_height_m.is_finite()
            && self.ozone_absorption_per_m.is_finite()
            && self.ozone_half_width_m.is_finite();
        if !finite {
            return Err(AirError {
                parameter: "*",
                expected: "finite",
            });
        }
        match checks.into_iter().find(|(_, _, ok)| !ok) {
            Some((parameter, expected, _)) => Err(AirError {
                parameter,
                expected,
            }),
            None => Ok(()),
        }
    }

    /// Extinction coefficient of the aerosol at the datum. The turbidity gives
    /// its vertical optical depth at 550 nm.
    pub fn aerosol_extinction_per_m(&self) -> DVec3 {
        let gas_depth = self.rayleigh_scattering_per_m.y * self.rayleigh_scale_height_m;
        let at_550 = (self.turbidity - 1.0) * gas_depth / self.aerosol_scale_height_m;
        let ratio = WAVELENGTHS_NM / 550.0;
        at_550
            * DVec3::new(
                ratio.x.powf(-self.aerosol_angstrom_exponent),
                ratio.y.powf(-self.aerosol_angstrom_exponent),
                ratio.z.powf(-self.aerosol_angstrom_exponent),
            )
    }

    fn density(&self, height_m: f64) -> Density {
        let height = height_m.max(0.0);
        Density {
            gas: (-height / self.rayleigh_scale_height_m).exp(),
            aerosol: (-height / self.aerosol_scale_height_m).exp(),
            ozone: (1.0 - (height - self.ozone_centre_m).abs() / self.ozone_half_width_m).max(0.0),
        }
    }
}

fn exp3(v: DVec3) -> DVec3 {
    DVec3::new(v.x.exp(), v.y.exp(), v.z.exp())
}

/// The integral of `exp(-extinction * s)` over a step.
fn attenuated_length(extinction: DVec3, length: f64) -> DVec3 {
    let along = |extinction: f64| {
        let depth = extinction * length;
        if depth < 1e-9 {
            length
        } else {
            -(-depth).exp_m1() / extinction
        }
    };
    DVec3::new(
        along(extinction.x),
        along(extinction.y),
        along(extinction.z),
    )
}

fn gas_phase(cosine: f64) -> f64 {
    3.0 / (16.0 * PI) * (1.0 + cosine * cosine)
}

/// Cornette-Shanks phase function.
fn aerosol_phase(g: f64, cosine: f64) -> f64 {
    let g2 = g * g;
    3.0 / (8.0 * PI) * (1.0 - g2) * (1.0 + cosine * cosine)
        / ((2.0 + g2) * (1.0 + g2 - 2.0 * g * cosine).powf(1.5))
}

fn bilinear(table: &[DVec3], width: usize, height: usize, x: f64, y: f64) -> DVec3 {
    let x = x.clamp(0.0, (width - 1) as f64);
    let y = y.clamp(0.0, (height - 1) as f64);
    let (i, j) = ((x as usize).min(width - 2), (y as usize).min(height - 2));
    let (fx, fy) = (x - i as f64, y - j as f64);
    let at = |i: usize, j: usize| table[j * width + i];
    at(i, j)
        .lerp(at(i + 1, j), fx)
        .lerp(at(i, j + 1).lerp(at(i + 1, j + 1), fx), fy)
}

/// The part of a ray inside the air.
#[derive(Clone, Copy)]
struct Span {
    start: f64,
    end: f64,
    /// The ray ends on the ground.
    ground: bool,
}

/// The light tables of one [`Air`] around one body.
pub struct AirTables {
    air: Air,
    ground_radius_m: f64,
    top_radius_m: f64,
    sun_angular_radius_rad: f64,
    aerosol_extinction: DVec3,
    transmittance: Vec<DVec3>,
    multiple: Vec<DVec3>,
    ground_sky: Vec<DVec3>,
}

impl AirTables {
    /// `ground_radius_m` is the body's datum radius and `sun_angular_radius_rad`
    /// the radius of the Sun's disc in its sky. The tables cost a fraction of a
    /// second, so a caller makes them off the frame.
    pub fn new(
        air: Air,
        ground_radius_m: f64,
        sun_angular_radius_rad: f64,
    ) -> Result<Self, AirError> {
        air.validate()?;
        if !(ground_radius_m.is_finite() && ground_radius_m > 0.0) {
            return Err(AirError {
                parameter: "the body's radius",
                expected: "positive",
            });
        }
        if !(0.0..PI / 2.0).contains(&sun_angular_radius_rad) {
            return Err(AirError {
                parameter: "the Sun's angular radius",
                expected: "zero or positive, and less than 90 degrees",
            });
        }
        let mut tables = Self {
            air,
            ground_radius_m,
            top_radius_m: ground_radius_m + air.top_height_m,
            sun_angular_radius_rad,
            aerosol_extinction: air.aerosol_extinction_per_m(),
            transmittance: Vec::new(),
            multiple: Vec::new(),
            ground_sky: Vec::new(),
        };
        tables.transmittance = tables.make_transmittance();
        tables.multiple = tables.make_multiple();
        tables.ground_sky = tables.make_ground_sky();
        Ok(tables)
    }

    pub fn air(&self) -> &Air {
        &self.air
    }

    pub fn ground_radius_m(&self) -> f64 {
        self.ground_radius_m
    }

    pub fn sun_angular_radius_rad(&self) -> f64 {
        self.sun_angular_radius_rad
    }

    /// Fraction of light that passes from outside the air: columns and rows, and
    /// the values row by row. With `H` for the top and `R` for the ground, the
    /// columns run evenly from the shortest way to the top to the way along the
    /// horizon, and the rows over `sqrt(h (2 R + h))` from the ground to the top.
    pub fn transmittance_table(&self) -> (UVec2, &[DVec3]) {
        let size = UVec2::new(TRANSMITTANCE_DISTANCES as u32, TRANSMITTANCE_HEIGHTS as u32);
        (size, &self.transmittance)
    }

    /// Radiance of light that has been scattered before, per unit of solar
    /// illuminance: columns and rows, and the values row by row. The columns run
    /// evenly over `(sign(c) sqrt(|c|) + 1) / 2` of the cosine `c` of the Sun's
    /// zenith angle, and the rows over `sqrt(h / H)`.
    pub fn multiple_scattering_table(&self) -> (UVec2, &[DVec3]) {
        (UVec2::splat(MULTIPLE_SIDE as u32), &self.multiple)
    }

    /// Cosine of the zenith angle of the horizon, seen from `radius` metres from
    /// the body's centre.
    fn horizon_cosine(&self, radius: f64) -> f64 {
        let sine = (self.ground_radius_m / radius).min(1.0);
        -(1.0 - sine * sine).sqrt()
    }

    fn extinction(&self, density: Density) -> DVec3 {
        density.gas * self.air.rayleigh_scattering_per_m
            + density.aerosol * self.aerosol_extinction
            + density.ozone * self.air.ozone_absorption_per_m
    }

    /// Distances where a ray is inside the air. `ground` says whether the ray
    /// starts below the horizon; the caller knows it exactly.
    fn span(&self, radius: f64, cosine: f64, ground: bool) -> Option<Span> {
        let closest = -radius * cosine;
        let chord = |sphere: f64| radius * radius * (cosine * cosine - 1.0) + sphere * sphere;
        let top = chord(self.top_radius_m);
        if top <= 0.0 || (radius > self.top_radius_m && cosine >= 0.0) {
            return None;
        }
        let start = (closest - top.sqrt()).max(0.0);
        let end = if ground {
            closest - chord(self.ground_radius_m).max(0.0).sqrt()
        } else {
            closest + top.sqrt()
        };
        (end > start).then_some(Span { start, end, ground })
    }

    /// Visit a ray in steps that get shorter toward its densest point:
    /// `visit(middle, length)`.
    fn steps(radius: f64, cosine: f64, span: Span, count: usize, mut visit: impl FnMut(f64, f64)) {
        let dense = (-radius * cosine).clamp(span.start, span.end);
        let mut previous = span.start;
        let mut advance = |distance: f64| {
            if distance > previous {
                visit(0.5 * (distance + previous), distance - previous);
                previous = distance;
            }
        };
        for i in 1..=count {
            let left = 1.0 - i as f64 / count as f64;
            advance(dense - (dense - span.start) * left * left);
        }
        for i in 1..=count {
            let part = i as f64 / count as f64;
            advance(dense + (span.end - dense) * part * part);
        }
    }

    fn make_transmittance(&self) -> Vec<DVec3> {
        let (ground, top) = (self.ground_radius_m, self.top_radius_m);
        let horizon = ((top - ground) * (top + ground)).sqrt();
        let mut table = Vec::with_capacity(TRANSMITTANCE_DISTANCES * TRANSMITTANCE_HEIGHTS);
        for j in 0..TRANSMITTANCE_HEIGHTS {
            let rho = horizon * j as f64 / (TRANSMITTANCE_HEIGHTS - 1) as f64;
            let radius = (rho * rho + ground * ground).sqrt();
            let (near, far) = (top - radius, rho + horizon);
            for i in 0..TRANSMITTANCE_DISTANCES {
                let distance =
                    near + (far - near) * i as f64 / (TRANSMITTANCE_DISTANCES - 1) as f64;
                let cosine = if distance <= 0.0 {
                    1.0
                } else {
                    ((horizon * horizon - rho * rho - distance * distance)
                        / (2.0 * radius * distance))
                        .clamp(-1.0, 1.0)
                };
                let mut depth = DVec3::ZERO;
                if let Some(span) = self.span(radius, cosine, false) {
                    Self::steps(radius, cosine, span, TRANSMITTANCE_STEPS, |t, dt| {
                        let r = (radius * radius + t * t + 2.0 * radius * cosine * t).sqrt();
                        depth += self.extinction(self.air.density(r - ground)) * dt;
                    });
                }
                table.push(exp3(-depth));
            }
        }
        table
    }

    /// Fraction of light that passes from outside the air to a point `height_m`
    /// above the datum, along a direction above the horizon.
    pub fn transmittance(&self, height_m: f64, zenith_cosine: f64) -> DVec3 {
        self.transmittance_to_top(self.ground_radius_m + height_m.max(0.0), zenith_cosine)
    }

    /// Radiance of the zenith per unit of solar illuminance.
    pub fn zenith_radiance(&self, height_m: f64, sun_elevation_rad: f64) -> DVec3 {
        let sun = sun_elevation_rad.sin();
        self.march(
            self.ground_radius_m + height_m.max(0.0),
            1.0,
            false,
            sun,
            sun,
            RAY_STEPS,
            Scattering::Phased,
        )
        .radiance
    }

    /// Fraction of light that passes from outside the air to a point, along a
    /// ray that does not meet the ground.
    fn transmittance_to_top(&self, radius: f64, cosine: f64) -> DVec3 {
        if radius >= self.top_radius_m && cosine >= 0.0 {
            return DVec3::ONE;
        }
        let (ground, top) = (self.ground_radius_m, self.top_radius_m);
        // A ray that enters the air from outside is looked up where it enters.
        let (radius, cosine) = if radius > top {
            let chord = radius * radius * (cosine * cosine - 1.0) + top * top;
            if chord <= 0.0 {
                return DVec3::ONE;
            }
            (top, -chord.sqrt() / top)
        } else {
            (radius.max(ground), cosine)
        };
        let horizon = ((top - ground) * (top + ground)).sqrt();
        let rho = ((radius - ground) * (radius + ground)).max(0.0).sqrt();
        let distance = (-radius * cosine
            + (radius * radius * (cosine * cosine - 1.0) + top * top)
                .max(0.0)
                .sqrt())
        .max(0.0);
        let (near, far) = (top - radius, rho + horizon);
        bilinear(
            &self.transmittance,
            TRANSMITTANCE_DISTANCES,
            TRANSMITTANCE_HEIGHTS,
            (distance - near) / (far - near) * (TRANSMITTANCE_DISTANCES - 1) as f64,
            rho / horizon * (TRANSMITTANCE_HEIGHTS - 1) as f64,
        )
    }

    /// Fraction of the Sun's light that reaches a point `height_m` above the
    /// datum: what the air lets through, times the part of the disc above the
    /// horizon. 1 above the air in sunlight, 0 at night.
    pub fn sunlight(&self, height_m: f64, sun_elevation_rad: f64) -> DVec3 {
        self.sunlight_at(
            self.ground_radius_m + height_m.max(0.0),
            sun_elevation_rad.sin(),
        )
    }

    fn sunlight_at(&self, radius: f64, sun_cosine: f64) -> DVec3 {
        let horizon = self.horizon_cosine(radius);
        let sine = (self.ground_radius_m / radius).min(1.0);
        let reach = (self.sun_angular_radius_rad * sine).max(1e-9);
        let above = (0.5 * ((sun_cosine - horizon) / reach + 1.0)).clamp(0.0, 1.0);
        if above == 0.0 {
            return DVec3::ZERO;
        }
        let part = above * above * (3.0 - 2.0 * above);
        self.transmittance_to_top(radius, sun_cosine.max(horizon)) * part
    }

    fn make_multiple(&self) -> Vec<DVec3> {
        let last = (MULTIPLE_SIDE - 1) as f64;
        // Directions of equal solid angle on a spiral.
        let directions: Vec<(f64, f64)> = (0..MULTIPLE_DIRECTIONS)
            .map(|k| {
                let k = k as f64 + 0.5;
                let cosine = 1.0 - 2.0 * k / MULTIPLE_DIRECTIONS as f64;
                let azimuth = k * PI * (1.0 + 5f64.sqrt());
                (cosine, (1.0 - cosine * cosine).sqrt() * azimuth.cos())
            })
            .collect();
        let mut table = Vec::with_capacity(MULTIPLE_SIDE * MULTIPLE_SIDE);
        for j in 0..MULTIPLE_SIDE {
            // Rays start inside the air, off both of its surfaces.
            let height = (self.air.top_height_m * (j as f64 / last).powi(2))
                .clamp(1.0, self.air.top_height_m * 0.999_99);
            let radius = self.ground_radius_m + height;
            let horizon = self.horizon_cosine(radius);
            for i in 0..MULTIPLE_SIDE {
                let x = 2.0 * i as f64 / last - 1.0;
                let sun = x * x.abs();
                let sun_sine = (1.0 - sun * sun).sqrt();
                let (mut once, mut again) = (DVec3::ZERO, DVec3::ZERO);
                for &(cosine, across) in &directions {
                    let ray = self.march(
                        radius,
                        cosine,
                        cosine < horizon,
                        sun,
                        cosine * sun + across * sun_sine,
                        MULTIPLE_STEPS,
                        Scattering::Isotropic,
                    );
                    once += ray.radiance;
                    again += ray.scattered;
                }
                let count = MULTIPLE_DIRECTIONS as f64;
                table.push(once / count / (DVec3::ONE - again / count));
            }
        }
        table
    }

    fn multiple_at(&self, radius: f64, sun_cosine: f64) -> DVec3 {
        let last = (MULTIPLE_SIDE - 1) as f64;
        let height = ((radius - self.ground_radius_m) / self.air.top_height_m).clamp(0.0, 1.0);
        bilinear(
            &self.multiple,
            MULTIPLE_SIDE,
            MULTIPLE_SIDE,
            0.5 * (sun_cosine.signum() * sun_cosine.abs().sqrt() + 1.0) * last,
            height.sqrt() * last,
        )
    }

    fn make_ground_sky(&self) -> Vec<DVec3> {
        (0..GROUND_SUNS)
            .map(|i| {
                let x = 2.0 * i as f64 / (GROUND_SUNS - 1) as f64 - 1.0;
                self.sky_illuminance_at(self.ground_radius_m + 1.0, x * x.abs(), 16)
            })
            .collect()
    }

    /// Light of the sky on a level surface that faces up.
    pub fn sky_illuminance(&self, height_m: f64, sun_elevation_rad: f64) -> DVec3 {
        self.sky_illuminance_at(
            self.ground_radius_m + height_m.max(1.0),
            sun_elevation_rad.sin(),
            RAY_STEPS,
        )
    }

    fn sky_illuminance_at(&self, radius: f64, sun: f64, steps: usize) -> DVec3 {
        const RINGS: usize = 16;
        const SECTORS: usize = 24;
        let sun_sine = (1.0 - sun * sun).max(0.0).sqrt();
        let mut sum = DVec3::ZERO;
        for ring in 0..RINGS {
            // Rings of equal projected solid angle.
            let cosine = ((ring as f64 + 0.5) / RINGS as f64).sqrt();
            let sine = (1.0 - cosine * cosine).sqrt();
            for sector in 0..SECTORS {
                let azimuth = PI * (sector as f64 + 0.5) / SECTORS as f64;
                sum += self
                    .march(
                        radius,
                        cosine,
                        false,
                        sun,
                        cosine * sun + sine * sun_sine * azimuth.cos(),
                        steps,
                        Scattering::Phased,
                    )
                    .radiance;
            }
        }
        sum * PI / (RINGS * SECTORS) as f64
    }

    /// Light of the lit ground at a Sun elevation, toward any direction.
    fn ground_radiance(&self, sun_cosine: f64, sky: bool) -> DVec3 {
        let mut light = self.sunlight_at(self.ground_radius_m, sun_cosine) * sun_cosine.max(0.0);
        if sky && !self.ground_sky.is_empty() {
            let last = (GROUND_SUNS - 1) as f64;
            let x = 0.5 * (sun_cosine.signum() * sun_cosine.abs().sqrt() + 1.0) * last;
            let i = (x as usize).min(GROUND_SUNS - 2);
            light += self.ground_sky[i].lerp(self.ground_sky[i + 1], x - i as f64);
        }
        self.air.ground_albedo / PI * light
    }

    /// Light along a ray. `sun` and `toward_sun` are the cosines of the Sun's
    /// zenith angle and of the angle between the ray and the Sun.
    #[allow(clippy::too_many_arguments)]
    fn march(
        &self,
        radius: f64,
        cosine: f64,
        ground: bool,
        sun: f64,
        toward_sun: f64,
        steps: usize,
        scattering: Scattering,
    ) -> Ray {
        let mut ray = Ray {
            radiance: DVec3::ZERO,
            scattered: DVec3::ZERO,
        };
        let Some(span) = self.span(radius, cosine, ground) else {
            return ray;
        };
        let (gas_phase, aerosol_phase) = match scattering {
            Scattering::Isotropic => (0.25 / PI, 0.25 / PI),
            Scattering::Phased => (
                gas_phase(toward_sun),
                aerosol_phase(self.air.aerosol_asymmetry, toward_sun),
            ),
        };
        let mut passed = DVec3::ONE;
        Self::steps(radius, cosine, span, steps, |t, dt| {
            let r = (radius * radius + t * t + 2.0 * radius * cosine * t).sqrt();
            let local_sun = ((radius * sun + t * toward_sun) / r).clamp(-1.0, 1.0);
            let density = self.air.density(r - self.ground_radius_m);
            let extinction = self.extinction(density);
            let gas = density.gas * self.air.rayleigh_scattering_per_m;
            let aerosol = density.aerosol
                * self.aerosol_extinction
                * self.air.aerosol_single_scattering_albedo;
            let mut source =
                self.sunlight_at(r, local_sun) * (gas * gas_phase + aerosol * aerosol_phase);
            if matches!(scattering, Scattering::Phased) {
                source += (gas + aerosol) * self.multiple_at(r, local_sun);
            }
            let kept = exp3(-extinction * dt);
            let length = attenuated_length(extinction, dt);
            ray.radiance += passed * source * length;
            ray.scattered += passed * (gas + aerosol) * length;
            passed *= kept;
        });
        if span.ground {
            let r = self.ground_radius_m;
            let local_sun = ((radius * sun + span.end * toward_sun) / r).clamp(-1.0, 1.0);
            ray.radiance +=
                passed * self.ground_radiance(local_sun, matches!(scattering, Scattering::Phased));
        }
        ray
    }
}

#[derive(Clone, Copy)]
enum Scattering {
    /// Equal in all directions, first order only: input of the multiple
    /// scattering table.
    Isotropic,
    /// The phase functions and all orders.
    Phased,
}

struct Ray {
    /// Radiance per unit of solar illuminance.
    radiance: DVec3,
    /// Fraction of a uniform light around the ray that it scatters inward.
    scattered: DVec3,
}

/// Grid of a [`SkyView`]: azimuth from the Sun, zenith angle above the horizon
/// and zenith angle below it.
const VIEW_AZIMUTHS: usize = 73;
const VIEW_ABOVE: usize = 129;
const VIEW_BELOW: usize = 65;

/// Everything that is seen from one height with the Sun at one elevation, as a
/// table over directions. The axes are X = the Sun's azimuth, Y = up. It is
/// symmetric about the plane of these two.
pub struct SkyView {
    /// Zenith angle of the edge of the air: 0 inside it.
    edge: f64,
    /// Zenith angle of the horizon.
    horizon: f64,
    above: Vec<DVec3>,
    below: Vec<DVec3>,
}

impl SkyView {
    pub fn new(tables: &AirTables, height_m: f64, sun_elevation_rad: f64) -> Self {
        let radius = tables.ground_radius_m + height_m.max(0.0);
        let horizon = PI - (tables.ground_radius_m / radius).min(1.0).asin();
        let edge = if radius > tables.top_radius_m {
            PI - (tables.top_radius_m / radius).asin()
        } else {
            0.0
        };
        let (sun, sun_sine) = (sun_elevation_rad.sin(), sun_elevation_rad.cos());
        let row = |zenith: f64, ground: bool, out: &mut Vec<DVec3>| {
            let (sine, cosine) = zenith.sin_cos();
            for i in 0..VIEW_AZIMUTHS {
                let part = i as f64 / (VIEW_AZIMUTHS - 1) as f64;
                let toward_sun = cosine * sun + sine * sun_sine * (PI * part * part).cos();
                out.push(
                    tables
                        .march(
                            radius,
                            cosine,
                            ground,
                            sun,
                            toward_sun.clamp(-1.0, 1.0),
                            RAY_STEPS,
                            Scattering::Phased,
                        )
                        .radiance,
                );
            }
        };
        let mut above = Vec::with_capacity(VIEW_AZIMUTHS * VIEW_ABOVE);
        for j in 0..VIEW_ABOVE {
            let part = j as f64 / (VIEW_ABOVE - 1) as f64;
            row(horizon - (horizon - edge) * part * part, false, &mut above);
        }
        let mut below = Vec::with_capacity(VIEW_AZIMUTHS * VIEW_BELOW);
        for j in 0..VIEW_BELOW {
            let part = j as f64 / (VIEW_BELOW - 1) as f64;
            row(horizon + (PI - horizon) * part * part, true, &mut below);
        }
        Self {
            edge,
            horizon,
            above,
            below,
        }
    }

    /// Zenith angle of the horizon, radians.
    pub fn horizon_rad(&self) -> f64 {
        self.horizon
    }

    /// Radiance per unit of solar illuminance from a unit direction.
    pub fn radiance(&self, direction: DVec3) -> DVec3 {
        let across = (direction.x * direction.x + direction.z * direction.z).sqrt();
        let zenith = across.atan2(direction.y);
        let azimuth = direction.z.abs().atan2(direction.x);
        let x = (azimuth / PI).sqrt() * (VIEW_AZIMUTHS - 1) as f64;
        if zenith > self.horizon {
            let part = ((zenith - self.horizon) / (PI - self.horizon)).sqrt();
            let y = part * (VIEW_BELOW - 1) as f64;
            bilinear(&self.below, VIEW_AZIMUTHS, VIEW_BELOW, x, y)
        } else if zenith < self.edge {
            DVec3::ZERO
        } else {
            let part = ((self.horizon - zenith) / (self.horizon - self.edge)).sqrt();
            let y = part * (VIEW_ABOVE - 1) as f64;
            bilinear(&self.above, VIEW_AZIMUTHS, VIEW_ABOVE, x, y)
        }
    }
}

/// Unit direction at a zenith angle and an azimuth from the Sun, in the axes of
/// a [`SkyView`].
pub fn sky_direction(zenith_rad: f64, azimuth_rad: f64) -> DVec3 {
    let (sine, cosine) = zenith_rad.sin_cos();
    let (z, x) = azimuth_rad.rem_euclid(TAU).sin_cos();
    DVec3::new(sine * x, cosine, sine * z)
}

/// The air whose sky the cameras of a scene show, as it lies in the render world.
/// The dome's owner keeps it on the dome while there is such a sky, so a renderer
/// that draws haze uses the light and the parameters of the sky and has none of
/// its own.
///
/// Positions and directions are those of the render world, in its `f32`. Heights
/// are `f64` and never the difference of two radii.
#[derive(Component, Clone)]
pub struct SunlitAir {
    pub tables: Arc<AirTables>,
    /// Solar illuminance outside the air for which the sky is drawn, lux per
    /// channel.
    pub solar_illuminance: DVec3,
    /// The camera for whose height the sky is drawn.
    pub eye: Vec3,
    /// Height of `eye` above the datum, metres.
    pub eye_height_m: f64,
    /// The vertical at `eye`.
    pub up: Vec3,
    pub toward_sun: Vec3,
}

impl PartialEq for SunlitAir {
    /// Tables are equal when they are the same ones.
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.tables, &other.tables)
            && self.solar_illuminance == other.solar_illuminance
            && self.eye == other.eye
            && self.eye_height_m == other.eye_height_m
            && self.up == other.up
            && self.toward_sun == other.toward_sun
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const EARTH_RADIUS_M: f64 = 6.371e6;
    const SUN_LUX: f64 = 128_000.0;

    fn clear_air() -> Air {
        Air {
            top_height_m: 100_000.0,
            rayleigh_scattering_per_m: DVec3::new(5.802e-6, 13.558e-6, 33.1e-6),
            rayleigh_scale_height_m: 8_000.0,
            turbidity: 2.0,
            aerosol_angstrom_exponent: 1.3,
            aerosol_single_scattering_albedo: 0.9,
            aerosol_scale_height_m: 1_200.0,
            aerosol_asymmetry: 0.8,
            ozone_absorption_per_m: DVec3::new(0.65e-6, 1.881e-6, 0.085e-6),
            ozone_centre_m: 25_000.0,
            ozone_half_width_m: 15_000.0,
            ground_albedo: DVec3::splat(0.3),
        }
    }

    fn tables() -> AirTables {
        AirTables::new(clear_air(), EARTH_RADIUS_M, (0.53f64 / 2.0).to_radians()).unwrap()
    }

    fn luminance(v: DVec3) -> f64 {
        v.dot(DVec3::new(0.2126, 0.7152, 0.0722)) * SUN_LUX
    }

    /// Straight up, each optical depth is coefficient times scale height; the
    /// ozone triangle has the area of its half width.
    #[test]
    fn vertical_transmittance_has_its_closed_form() {
        let air = clear_air();
        let depth = air.rayleigh_scattering_per_m * air.rayleigh_scale_height_m
            + air.aerosol_extinction_per_m() * air.aerosol_scale_height_m
            + air.ozone_absorption_per_m * air.ozone_half_width_m;
        let got = tables().sunlight(0.0, PI / 2.0);
        assert!((got - exp3(-depth)).abs().max_element() < 2e-3, "{got}");
        // Turbidity 2: as much aerosol as gas at 550 nm.
        let aerosol = air.aerosol_extinction_per_m().y * air.aerosol_scale_height_m;
        let gas = air.rayleigh_scattering_per_m.y * air.rayleigh_scale_height_m;
        assert!((aerosol / gas - 1.0).abs() < 1e-12);
    }

    /// Preetham's zenith luminance fit for turbidity 2 gives 3.5 kcd/m2 with the
    /// Sun at 30 degrees and 5.9 at 60. The fit is known to be bright for clear
    /// air, so the sky must lie between a third of it and all of it.
    #[test]
    fn a_day_sky_is_blue_and_brighter_at_the_horizon() {
        let tables = tables();
        for (elevation, fit) in [(30f64, 3_487.0), (60.0, 5_887.0)] {
            let sky = SkyView::new(&tables, 2.0, elevation.to_radians());
            let zenith = sky.radiance(DVec3::Y);
            let level = luminance(zenith);
            assert!(level > fit / 3.0 && level < fit, "{elevation}: {level}");
            assert!(zenith.z > 1.5 * zenith.x, "blue zenith: {zenith}");
            let horizon = sky.radiance(sky_direction(89f64.to_radians(), PI / 2.0));
            assert!(luminance(horizon) > 1.5 * level, "{elevation}");
        }
    }

    /// Published illuminance on level ground: about 100 klx with the Sun at 60
    /// degrees, a few lux at the end of civil twilight, under 0.1 at -12.
    #[test]
    fn illuminance_follows_the_sun_into_the_night() {
        let tables = tables();
        let total = |elevation: f64| {
            let e = elevation.to_radians();
            luminance(tables.sky_illuminance(2.0, e) + tables.sunlight(2.0, e) * e.sin().max(0.0))
        };
        assert!((90_000.0..115_000.0).contains(&total(60.0)));
        assert!((1.0..15.0).contains(&total(-6.0)));
        assert!(total(-12.0) < 0.1);
        assert!(total(-18.0) < 1e-3);
        assert_eq!(tables.sunlight(2.0, -0.02), DVec3::ZERO);
    }

    /// The graphics card reads the tables by the coordinates that their
    /// documentation gives.
    #[test]
    fn the_tables_are_read_by_their_documented_coordinates() {
        let tables = tables();
        let (ground, top) = (EARTH_RADIUS_M, tables.air().top_height_m);
        let (size, values) = tables.transmittance_table();
        assert_eq!(values.len(), (size.x * size.y) as usize);
        let at = |i: u32, j: u32| values[(j * size.x + i) as usize];
        // The first column looks straight up, and the last along the horizon.
        let row = 20;
        let part = f64::from(row) / f64::from(size.y - 1);
        let height = (part * part * top * (2.0 * ground + top) + ground * ground).sqrt() - ground;
        let horizon = -(height * (2.0 * ground + height)).sqrt() / (ground + height);
        assert!((at(0, row) - tables.transmittance(height, 1.0)).length() < 1e-6);
        assert!((at(size.x - 1, row) - tables.transmittance(height, horizon)).length() < 1e-6);

        let (size, values) = tables.multiple_scattering_table();
        assert_eq!(values.len(), (size.x * size.y) as usize);
        let (column, row) = (25, 9);
        let x = 2.0 * f64::from(column) / f64::from(size.x - 1) - 1.0;
        let y = f64::from(row) / f64::from(size.y - 1);
        let read = tables.multiple_at(ground + y * y * top, x * x.abs());
        assert!((values[(row * size.x + column) as usize] / read - DVec3::ONE).length() < 1e-6);
    }

    #[test]
    fn the_low_sun_is_red() {
        let light = tables().sunlight(2.0, 2f64.to_radians());
        assert!(
            light.x > 4.0 * light.y && light.y > 4.0 * light.z,
            "{light}"
        );
    }

    #[test]
    fn the_sky_fades_with_height_and_leaves_a_rim() {
        let tables = tables();
        let sun = 30f64.to_radians();
        let zenith = |height| luminance(SkyView::new(&tables, height, sun).radiance(DVec3::Y));
        assert!(zenith(10_000.0) < 0.5 * zenith(2.0));
        assert!(zenith(100_000.0) < 1.0);
        // From 400 km the horizon lies 19.8 degrees down.
        let orbit = SkyView::new(&tables, 400_000.0, sun);
        assert!((orbit.horizon_rad().to_degrees() - 109.79).abs() < 0.05);
        assert_eq!(
            orbit.radiance(sky_direction(80f64.to_radians(), 0.3)),
            DVec3::ZERO
        );
        let rim = orbit.radiance(sky_direction(109.2f64.to_radians(), 0.0));
        assert!(rim.z > 2.0 * rim.x && luminance(rim) > 1_000.0, "{rim}");
        assert_eq!(tables.sunlight(400_000.0, sun), DVec3::ONE);
    }

    /// With the Sun on the limb seen from orbit the lowest air is red.
    #[test]
    fn the_rim_is_red_at_the_terminator() {
        let orbit = SkyView::new(&tables(), 400_000.0, (-19f64).to_radians());
        let low = orbit.radiance(sky_direction(109.69f64.to_radians(), 0.0));
        assert!(low.x > 3.0 * low.y && low.y > 2.0 * low.z, "{low}");
        let high = orbit.radiance(sky_direction(108.8f64.to_radians(), 0.0));
        assert!(high.z > 2.0 * high.x, "{high}");
    }

    #[test]
    fn parameters_that_describe_no_air_are_named() {
        let mut air = clear_air();
        air.turbidity = 0.5;
        assert_eq!(air.validate().unwrap_err().parameter, "turbidity");
        air = clear_air();
        air.aerosol_scale_height_m = 0.0;
        assert_eq!(air.validate().unwrap_err().parameter, "aerosolScaleHeight");
        air = clear_air();
        air.ozone_centre_m = f64::NAN;
        assert_eq!(air.validate().unwrap_err().parameter, "ozoneCentre");
        assert!(AirTables::new(clear_air(), 0.0, 0.004).is_err());
    }
}
