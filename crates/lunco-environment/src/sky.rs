//! What the sky of the scene is now, for readers other than the renderers.
//!
//! The sky projection computes the sky from [`crate::air`] and publishes this
//! state beside it. It is presentation state: no simulation step reads it.

use bevy::math::DVec3;
use bevy::prelude::*;
use lunco_celestial::air::AirError;
use lunco_core::{DiagnosticSeverity, SceneResource};

/// Why a scene on a body with air has no sky.
#[derive(Clone, Debug, PartialEq)]
pub enum SkyProblem {
    /// The site's body is not in the registry, so it has no radius.
    UnknownBody(i32),
    /// The scene states its air but lies on no body and names none.
    NoBody,
    /// The scene lies on one body and names another, or the same one twice.
    TwoBodies { site: i32, stated: i32 },
    /// More than one scene root has air.
    SeveralSites(usize),
    /// The scene has no usable Sun.
    NoSun(&'static str),
    /// The parameters of the site describe no air.
    InvalidAir(AirError),
}

impl SkyProblem {
    /// Stable diagnostic code.
    pub fn code(&self) -> &'static str {
        match self {
            Self::UnknownBody(_) => "sky-body-unknown",
            Self::NoBody => "sky-body-missing",
            Self::TwoBodies { .. } => "sky-body-twice",
            Self::SeveralSites(_) => "sky-ambiguous",
            Self::NoSun(_) => "sky-without-sun",
            Self::InvalidAir(_) => "sky-air-invalid",
        }
    }

    /// Air without a Sun is dark, which a scene may want; the other problems are
    /// mistakes.
    pub fn severity(&self) -> DiagnosticSeverity {
        match self {
            Self::NoSun(_) => DiagnosticSeverity::Info,
            _ => DiagnosticSeverity::Warning,
        }
    }
}

impl core::fmt::Display for SkyProblem {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::UnknownBody(body) => {
                write!(f, "body {body} is not in the registry of celestial bodies")
            }
            Self::SeveralSites(count) => {
                write!(f, "{count} scene roots have air; keep one")
            }
            Self::NoBody => f.write_str(
                "the root applies `LunCoAtmosphereAPI`, but the scene lies on no body; \
                 author `lunco:atmosphere:body`, or give it a site with `LunCoAnchorAPI`",
            ),
            Self::TwoBodies { site, stated } => write!(
                f,
                "the site is on body {site}, and `lunco:atmosphere:body` names {stated}; \
                 remove `lunco:atmosphere:body`"
            ),
            Self::NoSun(reason) => write!(f, "no Sun lights the air: {reason}"),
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
    /// The scene's site has air.
    pub air: bool,
    /// Why there is no sky.
    pub problem: Option<SkyProblem>,
    /// The sky that the cameras show, once one exists.
    pub reading: Option<SkyReading>,
    /// The cameras show the sky of the present Sun, height and parameters.
    pub settled: bool,
}

impl SceneResource for SkyState {}
