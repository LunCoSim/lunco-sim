//! Far-field horizon beyond the composed terrain.
//!
//! Near the lunar poles the Sun and Earth stay within a few degrees of the
//! horizon, so massifs tens to hundreds of kilometres away decide when a site
//! is lit or in contact. That terrain lies far outside any DEM the surface
//! oracle can carry at landing resolution. A [`FarHorizonProfile`] stores the
//! skyline seen from the site as horizon elevation versus azimuth, precomputed
//! offline from a regional DEM with the body's curvature removed (see the
//! `far_horizon` example in `lunco-terrain-bake`). Physical sight lines treat a
//! ray below that skyline as blocked, in addition to the certified occlusion
//! of the composed surface.
//!
//! The profile belongs to one terrain and is expressed in that terrain's local
//! frame: azimuth is measured from local +X toward local +Z, elevation from the
//! local XZ plane. Parallax across the site is neglected, which holds while the
//! site is small compared with the distance to the skyline.

use bevy::math::DVec3;
use bevy::prelude::Component;
use std::sync::Arc;

/// Skyline elevation sampled at equal azimuth steps, starting at azimuth zero.
#[derive(Component, Clone, Debug, PartialEq)]
pub struct FarHorizonProfile {
    elevations_rad: Arc<[f64]>,
    key: u64,
}

impl FarHorizonProfile {
    /// Build from elevations in degrees, one per equal azimuth step. Needs at
    /// least four samples, all finite and within ±90°.
    pub fn from_degrees(elevations_deg: &[f64]) -> Option<Self> {
        if elevations_deg.len() < 4
            || !elevations_deg
                .iter()
                .all(|e| e.is_finite() && e.abs() <= 90.0)
        {
            return None;
        }
        let elevations_rad: Arc<[f64]> = elevations_deg.iter().map(|e| e.to_radians()).collect();
        let mut hash = lunco_precompute::Fnv1a::new();
        hash.write_u64(0xFA2_407E);
        hash.write_u64(elevations_rad.len() as u64);
        for e in elevations_rad.iter() {
            hash.write_u64(e.to_bits());
        }
        Some(Self {
            elevations_rad,
            key: hash.finish(),
        })
    }

    /// Content key of the samples, for fencing cached visibility.
    pub fn key(&self) -> u64 {
        self.key
    }

    pub fn samples(&self) -> usize {
        self.elevations_rad.len()
    }

    /// Skyline elevation, in radians, at an azimuth in radians. Linear between
    /// samples and periodic across azimuth zero.
    pub fn elevation_at(&self, azimuth_rad: f64) -> f64 {
        let n = self.elevations_rad.len();
        let position =
            azimuth_rad.rem_euclid(std::f64::consts::TAU) / std::f64::consts::TAU * n as f64;
        let lower = (position.floor() as usize) % n;
        let upper = (lower + 1) % n;
        let t = position - position.floor();
        self.elevations_rad[lower] * (1.0 - t) + self.elevations_rad[upper] * t
    }

    /// Whether a ray in the terrain's local frame points below the skyline.
    pub fn blocks(&self, local_direction: DVec3) -> bool {
        let horizontal = libm::hypot(local_direction.x, local_direction.z);
        if horizontal == 0.0 {
            // Straight up is above any skyline; straight down meets the ground.
            return local_direction.y <= 0.0;
        }
        let elevation = libm::atan2(local_direction.y, horizontal);
        let azimuth = libm::atan2(local_direction.z, local_direction.x);
        elevation < self.elevation_at(azimuth)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolates_periodically_and_blocks_below_the_skyline() {
        // A 4° ridge toward +X, open sky elsewhere at 0°.
        let profile = FarHorizonProfile::from_degrees(&[4.0, 0.0, 0.0, 0.0]).unwrap();
        assert!((profile.elevation_at(0.0) - 4f64.to_radians()).abs() < 1e-12);
        // Halfway between the last sample and azimuth zero wraps to 2°.
        let wrap = 1.75 * std::f64::consts::PI;
        assert!((profile.elevation_at(wrap) - 2f64.to_radians()).abs() < 1e-12);
        let at = |azimuth: f64, elevation_deg: f64| {
            let e = elevation_deg.to_radians();
            DVec3::new(azimuth.cos() * e.cos(), e.sin(), azimuth.sin() * e.cos())
        };
        assert!(profile.blocks(at(0.0, 3.0)));
        assert!(!profile.blocks(at(0.0, 5.0)));
        assert!(!profile.blocks(at(std::f64::consts::PI, 0.5)));
        assert!(!profile.blocks(DVec3::Y));
        assert!(profile.blocks(-DVec3::Y));
    }

    #[test]
    fn rejects_short_or_invalid_profiles_and_keys_by_content() {
        assert!(FarHorizonProfile::from_degrees(&[1.0, 2.0, 3.0]).is_none());
        assert!(FarHorizonProfile::from_degrees(&[1.0, 2.0, f64::NAN, 3.0]).is_none());
        assert!(FarHorizonProfile::from_degrees(&[1.0, 2.0, 91.0, 3.0]).is_none());
        let a = FarHorizonProfile::from_degrees(&[1.0, 2.0, 3.0, 4.0]).unwrap();
        let b = FarHorizonProfile::from_degrees(&[1.0, 2.0, 3.0, 4.5]).unwrap();
        assert_ne!(a.key(), b.key());
        assert_eq!(
            a.key(),
            FarHorizonProfile::from_degrees(&[1.0, 2.0, 3.0, 4.0])
                .unwrap()
                .key()
        );
    }
}
