//! The air of a body: what it consists of, and what a site states about it.
//!
//! The body registry says which bodies have air and with which parameters. A scene
//! that lies on such a body has this air; it states only what is different at its
//! site, in [`SiteAir`]. The sky, the light of the Sun, the haze and the light in
//! volumes are computed from the air that [`SiteAir::air_of`] gives, so a scene never
//! adds or removes one of them by itself.

use bevy::math::DVec3;
use bevy::prelude::{Component, Reflect};

/// Wavelengths of the red, green and blue channel, nm.
const WAVELENGTHS_NM: DVec3 = DVec3::new(680.0, 550.0, 440.0);

/// Parameters of a body's air. Lengths are metres, coefficients are per metre at
/// the datum.
#[derive(Clone, Copy, Debug, PartialEq, Reflect)]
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

impl Air {
    /// Clear air of the Earth. The coefficients are for 680, 550 and 440 nm, after
    /// Bruneton and Neyret 2008 and 2017 and Hillaire 2020.
    pub const EARTH: Self = Self {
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
    };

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
        if let Some((parameter, expected, _)) = checks.into_iter().find(|(_, _, ok)| !ok) {
            return Err(AirError {
                parameter,
                expected,
            });
        }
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
        Ok(())
    }

    /// Extinction coefficient of the aerosol at the datum. The turbidity gives
    /// its vertical optical depth at 550 nm.
    pub fn aerosol_extinction_per_m(&self) -> DVec3 {
        let gas_depth = self.rayleigh_scattering_per_m.y * self.rayleigh_scale_height_m;
        let at_550 = (self.turbidity - 1.0) * gas_depth / self.aerosol_scale_height_m;
        let ratio = WAVELENGTHS_NM / 550.0;
        at_550
            * DVec3::new(
                libm::pow(ratio.x, -self.aerosol_angstrom_exponent),
                libm::pow(ratio.y, -self.aerosol_angstrom_exponent),
                libm::pow(ratio.z, -self.aerosol_angstrom_exponent),
            )
    }
}

/// What a site states about its air. The body's value stands for each parameter
/// that is `None`.
#[derive(Component, Clone, Copy, Debug, PartialEq, Reflect)]
pub struct SiteAir {
    /// False for a scene without air on a body that has some, such as a studio.
    pub enabled: bool,
    /// The body whose air a flat scene has. `None` in a scene with a site, which has
    /// the air of the body that it lies on.
    pub body: Option<i32>,
    /// Factor on the photometric brightness of the stars.
    pub star_gain: f64,
    pub top_height_m: Option<f64>,
    pub rayleigh_scattering_per_m: Option<DVec3>,
    pub rayleigh_scale_height_m: Option<f64>,
    pub turbidity: Option<f64>,
    pub aerosol_angstrom_exponent: Option<f64>,
    pub aerosol_single_scattering_albedo: Option<f64>,
    pub aerosol_scale_height_m: Option<f64>,
    pub aerosol_asymmetry: Option<f64>,
    pub ozone_absorption_per_m: Option<DVec3>,
    pub ozone_centre_m: Option<f64>,
    pub ozone_half_width_m: Option<f64>,
    pub ground_albedo: Option<DVec3>,
}

impl Default for SiteAir {
    fn default() -> Self {
        Self {
            enabled: true,
            body: None,
            star_gain: 1.0,
            top_height_m: None,
            rayleigh_scattering_per_m: None,
            rayleigh_scale_height_m: None,
            turbidity: None,
            aerosol_angstrom_exponent: None,
            aerosol_single_scattering_albedo: None,
            aerosol_scale_height_m: None,
            aerosol_asymmetry: None,
            ozone_absorption_per_m: None,
            ozone_centre_m: None,
            ozone_half_width_m: None,
            ground_albedo: None,
        }
    }
}

impl SiteAir {
    /// The air at this site of a body with `body` as its air. `Ok(None)` when the body
    /// has none or the site states that it has none.
    pub fn air_of(&self, body: Option<&Air>) -> Result<Option<Air>, AirError> {
        let Some(body) = body.filter(|_| self.enabled) else {
            return Ok(None);
        };
        if !(self.star_gain.is_finite() && self.star_gain >= 0.0) {
            return Err(AirError {
                parameter: "starGain",
                expected: "zero or positive",
            });
        }
        let air = Air {
            top_height_m: self.top_height_m.unwrap_or(body.top_height_m),
            rayleigh_scattering_per_m: self
                .rayleigh_scattering_per_m
                .unwrap_or(body.rayleigh_scattering_per_m),
            rayleigh_scale_height_m: self
                .rayleigh_scale_height_m
                .unwrap_or(body.rayleigh_scale_height_m),
            turbidity: self.turbidity.unwrap_or(body.turbidity),
            aerosol_angstrom_exponent: self
                .aerosol_angstrom_exponent
                .unwrap_or(body.aerosol_angstrom_exponent),
            aerosol_single_scattering_albedo: self
                .aerosol_single_scattering_albedo
                .unwrap_or(body.aerosol_single_scattering_albedo),
            aerosol_scale_height_m: self
                .aerosol_scale_height_m
                .unwrap_or(body.aerosol_scale_height_m),
            aerosol_asymmetry: self.aerosol_asymmetry.unwrap_or(body.aerosol_asymmetry),
            ozone_absorption_per_m: self
                .ozone_absorption_per_m
                .unwrap_or(body.ozone_absorption_per_m),
            ozone_centre_m: self.ozone_centre_m.unwrap_or(body.ozone_centre_m),
            ozone_half_width_m: self.ozone_half_width_m.unwrap_or(body.ozone_half_width_m),
            ground_albedo: self.ground_albedo.unwrap_or(body.ground_albedo),
        };
        air.validate()?;
        Ok(Some(air))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_site_changes_only_what_it_states() {
        let hazy = SiteAir {
            turbidity: Some(4.0),
            ..Default::default()
        };
        assert_eq!(
            hazy.air_of(Some(&Air::EARTH)),
            Ok(Some(Air {
                turbidity: 4.0,
                ..Air::EARTH
            }))
        );
        let none = SiteAir {
            enabled: false,
            ..hazy
        };
        assert_eq!(none.air_of(Some(&Air::EARTH)), Ok(None));
        assert_eq!(hazy.air_of(None), Ok(None));
        let wrong = SiteAir {
            turbidity: Some(0.5),
            ..Default::default()
        };
        assert_eq!(
            wrong.air_of(Some(&Air::EARTH)).unwrap_err().parameter,
            "turbidity"
        );
    }
}
