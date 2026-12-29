//! How much of a target's disc natural bodies cover, seen from one observer.
//!
//! Terrain and authored optical proxies describe what stands around a probe.
//! Whole bodies, such as the planet a spacecraft orbits, are spheres from the
//! celestial catalog, and their cover is solved analytically from the same
//! simulation poses that resolve the target.

use bevy::math::DVec3;
use bevy::prelude::*;

/// A natural body that hides what lies behind it.
#[derive(Component, Clone, Copy, Debug, PartialEq)]
pub struct CelestialOccluder {
    /// Mean radius, metres.
    pub radius_m: f64,
    /// Greatest depth of the solid surface below `radius_m`, metres.
    pub surface_depth_m: f64,
}

impl CelestialOccluder {
    /// Radius of the sphere that hides targets from an observer `distance_m`
    /// from the body's centre, or `None` when the observer is inside it.
    ///
    /// Terrain owns the horizon of an observer near the surface, where the mean
    /// sphere can stand above the real ground. Below an altitude of
    /// `surface_depth_m` the sphere therefore shrinks with the observer, down to
    /// the deepest ground, and never hides a target the terrain leaves clear.
    /// Above that altitude it is the mean sphere, and the two meet continuously.
    pub fn radius_from(&self, distance_m: f64) -> Option<f64> {
        let deepest = self.radius_m - self.surface_depth_m;
        let radius = (distance_m - self.surface_depth_m).clamp(deepest, self.radius_m);
        (radius > 0.0 && distance_m > radius).then_some(radius)
    }
}

/// Visible fraction, `0..=1`, of a target disc behind one body.
///
/// `to_body` is the displacement from the observer to the body's centre and
/// `direction` the unit direction to the target, in the same axes. `range_m` is
/// the target's distance, `None` when it is infinitely far.
pub fn fraction_clear_of_body(
    occluder: &CelestialOccluder,
    to_body: DVec3,
    direction: DVec3,
    range_m: Option<f64>,
    target_radius_rad: f64,
) -> f64 {
    let distance = to_body.length();
    let Some(radius) = occluder.radius_from(distance) else {
        return 1.0;
    };
    // A target nearer than the body's limb stands in front of it.
    let limb = ((distance - radius) * (distance + radius)).sqrt();
    if range_m.is_some_and(|range| range <= limb) {
        return 1.0;
    }
    let separation = to_body.angle_between(direction);
    1.0 - covered_disc_fraction(separation, target_radius_rad, libm::asin(radius / distance))
}

/// Fraction of a disc of angular radius `target` covered by one of angular
/// radius `cover`, their centres `separation` apart. All angles in radians.
///
/// Contact and full cover are exact on the sphere. Between them the discs are
/// plane circles; the cover's plane radius is `tan(cover)`, which reproduces the
/// curvature of its edge, so a planet filling half the sky has a nearly straight
/// limb across the Sun.
fn covered_disc_fraction(separation: f64, target: f64, cover: f64) -> f64 {
    if separation >= cover + target {
        return 0.0;
    }
    if separation <= cover - target {
        return 1.0;
    }
    let plane_cover = libm::tan(cover);
    if separation <= target - cover {
        return (plane_cover / target).powi(2).min(1.0);
    }
    // The chord through both crossing points, measured from the target's centre
    // toward the cover. Written with the gap between that centre and the limb,
    // so a very large cover does not cancel its own radius.
    let gap = separation - cover;
    let chord =
        (gap * gap + 2.0 * gap * plane_cover + target * target) / (2.0 * (gap + plane_cover));
    let chord = chord.clamp(-target, target);
    let half_width = ((target - chord) * (target + chord)).sqrt();
    let beyond = crate::disc_fraction_above_edge(-chord / target);
    let bulge = circular_segment_area(plane_cover, half_width, gap + plane_cover - chord);
    (beyond + bulge / (std::f64::consts::PI * target * target)).clamp(0.0, 1.0)
}

/// Area of the segment a chord cuts from a circle of `radius`, with half-chord
/// `half_width` at signed distance `to_chord` from the centre.
fn circular_segment_area(radius: f64, half_width: f64, to_chord: f64) -> f64 {
    let half_angle = libm::atan2(half_width, to_chord);
    let shape = if half_angle < 1.0e-3 {
        // x - sin(x)cos(x) loses every digit for a short chord.
        2.0 / 3.0 * half_angle.powi(3)
    } else {
        half_angle - libm::sin(half_angle) * libm::cos(half_angle)
    };
    radius * radius * shape
}

#[cfg(test)]
mod tests {
    use super::*;

    const EARTH: CelestialOccluder = CelestialOccluder {
        radius_m: 6_371_000.0,
        surface_depth_m: 14_000.0,
    };
    const SUN_RADIUS: f64 = 0.004_65;

    fn sun_past_limb(altitude_m: f64, above_limb_rad: f64) -> f64 {
        let distance = EARTH.radius_m + altitude_m;
        let limb = (EARTH.radius_from(distance).unwrap() / distance).asin();
        let angle = limb + above_limb_rad;
        fraction_clear_of_body(
            &EARTH,
            DVec3::NEG_Y * distance,
            DVec3::new(angle.sin(), -angle.cos(), 0.0),
            None,
            SUN_RADIUS,
        )
    }

    #[test]
    fn the_limb_covers_the_sun_gradually() {
        assert_eq!(sun_past_limb(550_000.0, 1.01 * SUN_RADIUS), 1.0);
        assert_eq!(sun_past_limb(550_000.0, -1.01 * SUN_RADIUS), 0.0);
        let half = sun_past_limb(550_000.0, 0.0);
        assert!((half - 0.5).abs() < 2.0e-3, "{half}");
        let mut previous = 0.0;
        for step in -100..=100 {
            let clear = sun_past_limb(550_000.0, SUN_RADIUS * f64::from(step) / 100.0);
            assert!(clear >= previous, "{step}: {clear} < {previous}");
            assert!(clear - previous < 0.01, "jump at {step}");
            previous = clear;
        }
    }

    #[test]
    fn equal_and_small_discs_follow_the_lens_area() {
        // Two unit circles one radius apart overlap by 2π/3 - √3/2.
        let r = 1.0e-3;
        let expected = 2.0 / 3.0 - 3.0_f64.sqrt() / (2.0 * std::f64::consts::PI);
        assert!((covered_disc_fraction(r, r, r) - expected).abs() < 1.0e-5);
        // An annular transit hides the ratio of the two areas.
        assert!((covered_disc_fraction(0.0, r, 0.5 * r) - 0.25).abs() < 1.0e-6);
        // A point source is either covered or clear.
        assert_eq!(covered_disc_fraction(0.1, 0.0, 0.2), 1.0);
        assert_eq!(covered_disc_fraction(0.3, 0.0, 0.2), 0.0);
    }

    #[test]
    fn a_target_in_front_of_the_body_stays_clear() {
        let to_body = DVec3::NEG_Y * 7.0e6;
        let clear = |range| fraction_clear_of_body(&EARTH, to_body, DVec3::NEG_Y, range, 0.0);
        assert_eq!(clear(Some(6.0e5)), 1.0);
        assert_eq!(clear(Some(1.4e7)), 0.0);
        assert_eq!(clear(None), 0.0);
    }

    #[test]
    fn near_the_ground_the_sphere_stays_below_the_terrain() {
        // Standing on the deepest ground, or inside the body, hides nothing.
        assert_eq!(EARTH.radius_from(EARTH.radius_m - 14_000.0), None);
        // At the mean surface a Sun three degrees below the horizontal belongs to
        // the terrain, while the midnight Sun is behind the planet.
        let at = |degrees: f64| {
            let (sin, cos) = degrees.to_radians().sin_cos();
            let sun = DVec3::new(cos, sin, 0.0);
            fraction_clear_of_body(&EARTH, DVec3::NEG_Y * EARTH.radius_m, sun, None, SUN_RADIUS)
        };
        assert_eq!(at(-3.0), 1.0);
        assert_eq!(at(-60.0), 0.0);
        // The full sphere is in force from one depth above the mean surface.
        assert_eq!(
            EARTH.radius_from(EARTH.radius_m + 14_000.0),
            Some(EARTH.radius_m)
        );
    }
}
