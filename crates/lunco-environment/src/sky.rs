//! What the sky of the scene is now, for readers other than the renderers.
//!
//! The dome projection computes the sky from [`crate::air`] and publishes this
//! state beside it. It is presentation state: no simulation step reads it.

use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_core::SceneResource;

/// Why a scene with an atmosphere dome has no sky.
#[derive(Clone, Debug, PartialEq)]
pub enum SkyProblem {
    /// The scene does not say where on which body it lies.
    NoSite,
    /// The site is on another body than the air.
    OtherBody { site: i32, air: i32 },
    /// The site's body is not in the registry, so it has no radius.
    UnknownBody(i32),
    /// The scene has no usable Sun.
    NoSun(&'static str),
    /// More than one dome claims to be the scene's air.
    SeveralAirs(usize),
    /// The authored parameters describe no air.
    InvalidAir(crate::air::AirError),
}

impl SkyProblem {
    /// Stable diagnostic code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::NoSite => "sky-without-site",
            Self::OtherBody { .. } => "sky-of-another-body",
            Self::UnknownBody(_) => "sky-body-unknown",
            Self::NoSun(_) => "sky-without-sun",
            Self::SeveralAirs(_) => "sky-ambiguous",
            Self::InvalidAir(_) => "sky-air-invalid",
        }
    }
}

impl core::fmt::Display for SkyProblem {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::NoSite => write!(
                f,
                "the scene has no site, so its sky has no height and no vertical; apply \
                 `LunCoAnchorAPI` to the root prim"
            ),
            Self::OtherBody { site, air } => write!(
                f,
                "the site is on body {site} and the air belongs to body {air}; the scene gets no \
                 sky"
            ),
            Self::UnknownBody(body) => {
                write!(f, "body {body} is not in the registry of celestial bodies")
            }
            Self::NoSun(reason) => write!(f, "no Sun lights the air: {reason}"),
            Self::SeveralAirs(count) => {
                write!(f, "{count} domes apply `LunCoAtmosphereAPI`; keep one")
            }
            Self::InvalidAir(error) => write!(f, "{error}"),
        }
    }
}

/// The light of the sky that the cameras show. Illuminance is in lux and
/// luminance in cd/m², per channel.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SkyReading {
    /// NAIF id of the body.
    pub body: i32,
    /// Height above the datum for which the sky was computed.
    pub height_m: f64,
    pub sun_elevation_deg: f64,
    /// Fraction of the Sun's light that reaches the camera.
    pub sun_fraction: DVec3,
    pub zenith: DVec3,
    /// One degree above the horizon, at a right angle to the Sun's azimuth.
    pub horizon: DVec3,
    /// Light of the sky alone on a level surface that faces up.
    pub sky_illuminance: DVec3,
    /// The picture of the sky includes stars.
    pub stars: bool,
}

/// State of the scene's computed sky.
#[derive(Resource, Clone, Debug, Default, PartialEq)]
pub struct SkyState {
    /// The scene has an atmosphere dome.
    pub authored: bool,
    /// Why there is no sky.
    pub problem: Option<SkyProblem>,
    /// The sky that the cameras show, once one exists.
    pub reading: Option<SkyReading>,
    /// The cameras show the sky of the present Sun, height and parameters.
    pub settled: bool,
}

impl SceneResource for SkyState {}
