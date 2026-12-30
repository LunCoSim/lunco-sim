//! Keplerian propagation with an optional secular J2 term (`docs/architecture/43-orbital-view.md`).
//!
//! Without a J2 value on the central body the orbit is pure two-body. With
//! one, the node, the argument of periapsis and the mean anomaly drift at the
//! first-order secular J2 rates (Vallado, *Fundamentals of Astrodynamics*,
//! §9.6): the orbit plane precesses, which is what makes a sun-synchronous
//! orbit sun-synchronous. Short-period J2 terms are not modeled.
//!
//! Elements are referenced to the **body's equator**: inclination is measured
//! from the body's equatorial plane and RAAN about the body's pole — the same
//! pole latitudes use in [`crate::geo`], so "i = 90°" really does fly over the
//! geographic poles of the rendered globe (`geo::tests::
//! polar_orbit_passes_over_the_geographic_poles` locks exactly that).
//!
//! [`KeplerianElements::position_bevy_m`] returns the orbit in a **pole-up
//! ORBIT frame** (pole = +Y): body-centered meters, Bevy axes. To place it,
//! lift it into the engine frame with [`crate::geo::equatorial_frame`] — which
//! tilts +Y onto the body's real pole — and only then compose the body's spin.
//! `placement::place_celestial_bound_entities` is the reference consumer.
//!
//! **Do not skip that lift.** This doc used to make the claim above while the
//! code did not: the orbit was built about +Y, `placement` cancelled the FULL
//! body rotation on top, the two collapsed, and inclination ended up measured
//! about the **ecliptic** pole. For Earth (23.44° tilt) an ISS-like i = 51.6°
//! orbit had a ground-track latitude wrong by up to ±23.4°, and RAAN was not
//! comparable to any TLE.
//!
//! Classic chain: mean anomaly → Kepler's equation (Newton) → perifocal →
//! Rz(Ω)·Rx(i)·Rz(ω) in z-up math axes → remap to Bevy (x, z, −y), identical
//! to the axis remap in `coords::ecliptic_to_bevy`.

use bevy::math::DVec3;
use bevy::prelude::*;
use std::f64::consts::TAU;

/// Classical orbital elements (meters, degrees) at a reference epoch.
#[derive(Debug, Clone, Copy, PartialEq, Reflect)]
pub struct KeplerianElements {
    pub semi_major_axis_m: f64,
    pub eccentricity: f64,
    pub inclination_deg: f64,
    /// Right ascension of the ascending node (about the body pole).
    pub raan_deg: f64,
    pub arg_periapsis_deg: f64,
    /// Mean anomaly at [`Self::epoch_jd`].
    pub mean_anomaly_deg: f64,
    pub epoch_jd: f64,
}

impl Default for KeplerianElements {
    fn default() -> Self {
        Self {
            semi_major_axis_m: 6540.0e3,
            eccentricity: 0.0,
            inclination_deg: 0.0,
            raan_deg: 0.0,
            arg_periapsis_deg: 0.0,
            mean_anomaly_deg: 0.0,
            epoch_jd: lunco_time::J2000_JD,
        }
    }
}

/// Second zonal harmonic of a central body's gravity field.
#[derive(Debug, Clone, Copy, PartialEq, Reflect)]
pub struct ZonalJ2 {
    /// Unnormalized J2 coefficient (dimensionless).
    pub j2: f64,
    /// Equatorial reference radius the coefficient is defined for, in meters.
    pub reference_radius_m: f64,
}

/// The central-body gravity an orbit is propagated in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CentralGravity {
    /// Gravitational parameter G·M in m³/s².
    pub gm: f64,
    /// Oblateness term; `None` propagates pure two-body motion.
    pub j2: Option<ZonalJ2>,
}

/// Secular element rates in rad/s.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SecularRates {
    /// Rate of the right ascension of the ascending node.
    pub raan_rad_s: f64,
    /// Rate of the argument of periapsis.
    pub arg_periapsis_rad_s: f64,
    /// Rate of the mean anomaly (mean motion plus its J2 correction).
    pub mean_anomaly_rad_s: f64,
}

/// Puts an entity on a Keplerian orbit around a registry body.
#[derive(Component, Debug, Clone, Copy, Reflect)]
#[reflect(Component)]
pub struct KeplerOrbit {
    /// NAIF id of the central body (301 Moon, 399 Earth).
    pub body: i32,
    pub elements: KeplerianElements,
}

// TODO(backlog): migrate this hand-rolled Newton solve to lox-space's vetted
// Keplerian propagation (already in the workspace dependency family) — see the
// engineering-backlog doc in docs/architecture (lox-space Kepler propagation).
/// Solve Kepler's equation M = E − e·sinE for the eccentric anomaly (Newton).
///
/// Elliptic only: `e` is clamped below 1 (parabolic/hyperbolic orbits are not
/// modeled, and `e ≥ 1` would drive the Newton derivative to zero). A solve
/// that exits the iteration budget with a residual above tolerance logs the
/// degraded result rather than returning it silently.
pub fn solve_kepler(mean_anomaly_rad: f64, e: f64) -> f64 {
    // Callers are expected to hand in an elliptical eccentricity; the clamp keeps
    // release builds finite, but a debug build should surface the bad orbit at the
    // source rather than silently propagating a quietly reinterpreted one.
    debug_assert!(
        (0.0..1.0).contains(&e),
        "solve_kepler is elliptic-only, got e={e}"
    );
    let e = e.clamp(0.0, 0.999_999);
    let m = mean_anomaly_rad.rem_euclid(TAU);
    // High-eccentricity orbits converge better seeded at π.
    let mut ecc_anom = if e > 0.8 { std::f64::consts::PI } else { m };
    for _ in 0..30 {
        let f = ecc_anom - e * libm::sin(ecc_anom) - m;
        let fp = 1.0 - e * libm::cos(ecc_anom);
        // Near-parabolic eccentricities drive the derivative towards zero at
        // periapsis; taking the step there throws the iterate to infinity and
        // poisons every later pass. Keep the best iterate so far and let the
        // residual check below report the degraded solve.
        if fp.abs() < 1e-12 {
            break;
        }
        let step = f / fp;
        ecc_anom -= step;
        if step.abs() < 1e-13 {
            break;
        }
    }
    let residual = ecc_anom - e * libm::sin(ecc_anom) - m;
    if residual.abs() > 1e-9 {
        warn!("[kepler] Newton solve did not converge (M={m}, e={e}, residual={residual:e})");
    }
    ecc_anom
}

/// Why a state vector describes no orbit this propagator can continue.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OrbitStateError {
    NonFinite,
    /// The body has no gravitational parameter.
    NoGravity,
    /// Zero position, or motion straight toward or away from the centre.
    Radial,
    /// Parabolic or hyperbolic: the orbit is not closed.
    Unbound,
}

impl std::fmt::Display for OrbitStateError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::NonFinite => "the state is not finite",
            Self::NoGravity => "the central body has no gravitational parameter",
            Self::Radial => "the state has no orbital plane (zero or purely radial motion)",
            Self::Unbound => {
                "the state is on an escape trajectory; only closed orbits are supported"
            }
        })
    }
}

impl KeplerianElements {
    /// Elements of the orbit through one state vector.
    ///
    /// `position_m` and `velocity_m_s` are body-centred in the body's inertial
    /// equatorial frame, the frame the elements are measured in: +Z is the pole
    /// and +X the direction RAAN is counted from. `j2000_s` is the state's time
    /// in seconds since J2000. [`Self::position_bevy_m`] at that time returns the
    /// same position.
    pub fn from_state(
        position_m: DVec3,
        velocity_m_s: DVec3,
        j2000_s: f64,
        central: &CentralGravity,
    ) -> Result<Self, OrbitStateError> {
        if !position_m.is_finite() || !velocity_m_s.is_finite() || !j2000_s.is_finite() {
            return Err(OrbitStateError::NonFinite);
        }
        if !central.gm.is_finite() || central.gm <= 0.0 {
            return Err(OrbitStateError::NoGravity);
        }
        let radius = position_m.length();
        let momentum = position_m.cross(velocity_m_s);
        let momentum_scale = radius * velocity_m_s.length();
        if momentum.length() <= 1.0e-9 * momentum_scale || momentum_scale == 0.0 {
            return Err(OrbitStateError::Radial);
        }
        let a = 1.0 / (2.0 / radius - velocity_m_s.length_squared() / central.gm);
        let ecc_vector = velocity_m_s.cross(momentum) / central.gm - position_m / radius;
        let e = ecc_vector.length();
        // `position_bevy_m` limits eccentricity to the same bound.
        if !a.is_finite() || a <= 0.0 || e >= 0.999_999 {
            return Err(OrbitStateError::Unbound);
        }
        let normal = momentum.normalize();
        // An equatorial orbit has no node and a circular one no periapsis. Their
        // angles are then counted from +X and from the node.
        let node = DVec3::Z.cross(normal).try_normalize().unwrap_or(DVec3::X);
        let across = normal.cross(node);
        let in_plane = |v: DVec3| libm::atan2(v.dot(across), v.dot(node));
        let arg_periapsis = if e > 0.0 { in_plane(ecc_vector) } else { 0.0 };
        // The angle from the node fixes the position. Taking the anomaly as its
        // difference from the periapsis cancels the periapsis' own uncertainty,
        // which is large on a nearly circular orbit.
        let true_anomaly = in_plane(position_m) - arg_periapsis;
        let ecc_anomaly = 2.0
            * libm::atan2(
                (1.0 - e).sqrt() * libm::sin(0.5 * true_anomaly),
                (1.0 + e).sqrt() * libm::cos(0.5 * true_anomaly),
            );
        let epoch_jd = lunco_time::J2000_JD + j2000_s / lunco_time::SECS_PER_DAY;
        let mut elements = Self {
            semi_major_axis_m: a,
            eccentricity: e,
            inclination_deg: libm::acos(normal.z.clamp(-1.0, 1.0)).to_degrees(),
            raan_deg: libm::atan2(node.y, node.x).to_degrees(),
            arg_periapsis_deg: arg_periapsis.to_degrees(),
            mean_anomaly_deg: 0.0,
            epoch_jd,
        };
        // A Julian date is too coarse to hold the time itself, so the anomaly is
        // moved to the date that was stored.
        let rounding_s = j2000_s - (epoch_jd - lunco_time::J2000_JD) * lunco_time::SECS_PER_DAY;
        let mean_anomaly = ecc_anomaly
            - e * libm::sin(ecc_anomaly)
            - elements.secular_rates(central).mean_anomaly_rad_s * rounding_s;
        elements.mean_anomaly_deg = mean_anomaly.to_degrees();
        Ok(elements)
    }

    /// Orbital period in seconds for central-body `gm` (m³/s²).
    pub fn period_s(&self, gm: f64) -> f64 {
        let a = self.semi_major_axis_m;
        TAU * (a * a * a / gm).sqrt()
    }

    /// Secular rates of the node, argument of periapsis and mean anomaly.
    ///
    /// Two-body motion has only the mean motion `n = sqrt(GM/a³)`. With J2,
    /// with `p = a(1 − e²)` and `k = 1.5·J2·(R/p)²·n`:
    /// `dΩ/dt = −k·cos i`, `dω/dt = k·(2 − 2.5·sin² i)` and
    /// `dM/dt = n + k·sqrt(1 − e²)·(1 − 1.5·sin² i)`.
    pub fn secular_rates(&self, central: &CentralGravity) -> SecularRates {
        let a = self.semi_major_axis_m;
        let e = self.eccentricity.clamp(0.0, 0.999_999);
        let n = (central.gm / (a * a * a)).sqrt();
        let Some(zonal) = central.j2 else {
            return SecularRates {
                raan_rad_s: 0.0,
                arg_periapsis_rad_s: 0.0,
                mean_anomaly_rad_s: n,
            };
        };
        let p = a * (1.0 - e * e);
        let k = 1.5 * zonal.j2 * (zonal.reference_radius_m / p).powi(2) * n;
        let (sin_i, cos_i) = libm::sincos(self.inclination_deg.to_radians());
        let sin2_i = sin_i * sin_i;
        SecularRates {
            raan_rad_s: -k * cos_i,
            arg_periapsis_rad_s: k * (2.0 - 2.5 * sin2_i),
            mean_anomaly_rad_s: n + k * (1.0 - e * e).sqrt() * (1.0 - 1.5 * sin2_i),
        }
    }

    /// One closed revolution of the orbit as it is at `epoch_jd`, in the axes of
    /// [`Self::position_bevy_m`]. The first and last of the `segments + 1`
    /// points are the body itself. Points are evenly spaced in eccentric
    /// anomaly, so an eccentric orbit stays smooth at periapsis.
    pub fn revolution_bevy_m(
        &self,
        central: &CentralGravity,
        epoch_jd: f64,
        segments: u32,
    ) -> impl Iterator<Item = DVec3> + use<> {
        let e = self.eccentricity.clamp(0.0, 0.999_999);
        let dt_s = (epoch_jd - self.epoch_jd) * 86_400.0;
        let mean_now = self.mean_anomaly_deg.to_radians()
            + self.secular_rates(central).mean_anomaly_rad_s * dt_s;
        let eccentric_now = solve_kepler(mean_now, e);
        let mean_at = move |eccentric: f64| eccentric - e * libm::sin(eccentric);
        let (orbit, central) = (*self, *central);
        (0..=segments).map(move |index| {
            let ahead = TAU * f64::from(index % segments.max(1)) / f64::from(segments.max(1));
            let mean_ahead = mean_at(eccentric_now + ahead) - mean_at(eccentric_now);
            Self {
                mean_anomaly_deg: orbit.mean_anomaly_deg + mean_ahead.to_degrees(),
                ..orbit
            }
            .position_bevy_m(&central, epoch_jd)
        })
    }

    /// Body-centered position at `epoch_jd` in **Bevy axes, meters** (pole = +Y).
    pub fn position_bevy_m(&self, central: &CentralGravity, epoch_jd: f64) -> DVec3 {
        let a = self.semi_major_axis_m;
        let e = self.eccentricity.clamp(0.0, 0.999_999);
        let rates = self.secular_rates(central);
        let dt_s = (epoch_jd - self.epoch_jd) * 86_400.0;
        let m = self.mean_anomaly_deg.to_radians() + rates.mean_anomaly_rad_s * dt_s;
        let raan = self.raan_deg.to_radians() + rates.raan_rad_s * dt_s;
        let arg_periapsis = self.arg_periapsis_deg.to_radians() + rates.arg_periapsis_rad_s * dt_s;
        let ecc_anom = solve_kepler(m, e);
        let (sin_e, cos_e) = libm::sincos(ecc_anom);
        // Perifocal (z-up math axes): x toward periapsis, z = orbit normal.
        let x_pf = a * (cos_e - e);
        let y_pf = a * (1.0 - e * e).sqrt() * sin_e;

        let (sin_o, cos_o) = libm::sincos(raan);
        let (sin_i, cos_i) = libm::sincos(self.inclination_deg.to_radians());
        let (sin_w, cos_w) = libm::sincos(arg_periapsis);

        // Rz(Ω)·Rx(i)·Rz(ω) applied to (x_pf, y_pf, 0).
        let x1 = cos_w * x_pf - sin_w * y_pf;
        let y1 = sin_w * x_pf + cos_w * y_pf;
        let y2 = cos_i * y1;
        let z2 = sin_i * y1;
        let x = cos_o * x1 - sin_o * y2;
        let y = sin_o * x1 + cos_o * y2;
        let z = z2;

        // z-up math axes → Bevy Y-up (same remap as coords::ecliptic_to_bevy).
        DVec3::new(x, z, -y)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GM_MOON: f64 = 4.9048695e12;
    const MOON: CentralGravity = CentralGravity {
        gm: GM_MOON,
        j2: None,
    };

    #[test]
    fn kepler_solver_converges() {
        for e in [0.0, 0.3, 0.6, 0.9, 0.97] {
            for m_deg in [0.0_f64, 45.0, 123.0, 180.0, 271.0, 359.0] {
                let m = m_deg.to_radians();
                let ecc = solve_kepler(m, e);
                let back = ecc - e * ecc.sin();
                assert!(
                    (back - m.rem_euclid(TAU)).abs() < 1e-10,
                    "e={e} M={m_deg}: E={ecc} → M'={back}"
                );
            }
        }
    }

    #[test]
    fn a_revolution_starts_and_ends_at_the_body_and_stays_on_the_orbit() {
        let orbit = KeplerianElements {
            semi_major_axis_m: 24_000.0e3,
            eccentricity: 0.7,
            inclination_deg: 63.4,
            mean_anomaly_deg: 200.0,
            ..default()
        };
        let jd = orbit.epoch_jd + 0.37;
        let points: Vec<_> = orbit.revolution_bevy_m(&EARTH_J2, jd, 90).collect();
        let body = orbit.position_bevy_m(&EARTH_J2, jd);
        assert_eq!(points.len(), 91);
        assert!(points[0].distance(body) < 1e-3);
        assert!(points[90].distance(body) < 1e-3);
        let (low, high) = points.iter().fold((f64::MAX, 0.0_f64), |(low, high), p| {
            (low.min(p.length()), high.max(p.length()))
        });
        assert!(low >= 7_200.0e3 - 1.0 && low < 7_300.0e3, "periapsis {low}");
        assert!(
            high <= 40_800.0e3 + 1.0 && high > 40_700.0e3,
            "apoapsis {high}"
        );
    }

    const EARTH_J2: CentralGravity = CentralGravity {
        gm: 3.986_004_418e14,
        j2: Some(ZonalJ2 {
            j2: 1.082_626_68e-3,
            reference_radius_m: 6_378_137.0,
        }),
    };

    /// Body-equatorial axes (+Z pole) of a Bevy-axes vector.
    fn equatorial(v: DVec3) -> DVec3 {
        DVec3::new(v.x, -v.z, v.y)
    }

    #[test]
    fn a_state_vector_continues_the_orbit_it_came_from() {
        // Late in 2026, where a Julian date rounds the time by up to 20 µs.
        let time_s = 850_996_812.345_678;
        for (e, i, raan, argp, m) in [
            (0.001, 97.6, 67.5, 30.0, 10.0),
            (0.0, 51.6, 200.0, 0.0, 123.0),
            (1.0e-9, 51.6, 200.0, 40.0, 123.0),
            (0.0, 0.0, 0.0, 0.0, 300.0),
            (0.7, 63.4, 310.0, 270.0, 181.0),
            (0.2, 179.0, 10.0, 80.0, 350.0),
        ] {
            let source = KeplerianElements {
                semi_major_axis_m: 6_928_137.0,
                eccentricity: e,
                inclination_deg: i,
                raan_deg: raan,
                arg_periapsis_deg: argp,
                mean_anomaly_deg: m,
                epoch_jd: lunco_time::J2000_JD,
            };
            // Two-body velocity of the source at its epoch, from its geometry.
            let two_body = CentralGravity {
                j2: None,
                ..EARTH_J2
            };
            let at = |seconds: f64| {
                equatorial(source.position_bevy_m(
                    &two_body,
                    lunco_time::J2000_JD + seconds / lunco_time::SECS_PER_DAY,
                ))
            };
            let step = 20.0;
            let position = at(0.0);
            let velocity =
                (8.0 * (at(step) - at(-step)) - (at(2.0 * step) - at(-2.0 * step))) / (12.0 * step);
            let derived =
                KeplerianElements::from_state(position, velocity, time_s, &EARTH_J2).unwrap();
            let epoch = lunco_time::J2000_JD + time_s / lunco_time::SECS_PER_DAY;
            let error = equatorial(derived.position_bevy_m(&EARTH_J2, epoch)) - position;
            // The date holds the time to 20 µs, 0.2 m of motion, which the anomaly
            // absorbs: evaluated at that date the body is where it was at that date.
            assert!(error.length() < 0.4, "e={e} i={i}: {error}");
            assert!(
                (derived.semi_major_axis_m - source.semi_major_axis_m).abs() < 2.0e3,
                "e={e} i={i}: a={}",
                derived.semi_major_axis_m
            );
        }
    }

    #[test]
    fn states_without_a_closed_orbit_are_refused() {
        let state = |position, velocity| {
            KeplerianElements::from_state(position, velocity, 0.0, &EARTH_J2).unwrap_err()
        };
        let r = DVec3::X * 7.0e6;
        assert_eq!(state(DVec3::ZERO, DVec3::Y), OrbitStateError::Radial);
        assert_eq!(state(r, DVec3::ZERO), OrbitStateError::Radial);
        assert_eq!(state(r, DVec3::X * 100.0), OrbitStateError::Radial);
        assert_eq!(state(r, DVec3::Y * 12_000.0), OrbitStateError::Unbound);
        assert_eq!(state(r, DVec3::Y * f64::NAN), OrbitStateError::NonFinite);
    }

    #[test]
    fn circular_orbit_keeps_radius_and_period() {
        let el = KeplerianElements {
            semi_major_axis_m: 2000.0e3,
            eccentricity: 0.0,
            inclination_deg: 90.0,
            ..Default::default()
        };
        let period_days = el.period_s(GM_MOON) / 86_400.0;
        let p0 = el.position_bevy_m(&MOON, el.epoch_jd);
        assert!((p0.length() - 2000.0e3).abs() < 1.0);
        for frac in [0.25, 0.5, 0.75] {
            let p = el.position_bevy_m(&MOON, el.epoch_jd + frac * period_days);
            assert!(
                (p.length() - 2000.0e3).abs() < 1.0,
                "radius drifted at {frac}"
            );
        }
        // Full period returns to the start.
        let p1 = el.position_bevy_m(&MOON, el.epoch_jd + period_days);
        assert!(
            (p1 - p0).length() < 10.0,
            "period return error {}",
            (p1 - p0).length()
        );
    }

    #[test]
    fn elliptic_orbit_hits_periapsis_and_apoapsis() {
        let a = 6540.0e3;
        let e = 0.6;
        let el = KeplerianElements {
            semi_major_axis_m: a,
            eccentricity: e,
            inclination_deg: 57.7,
            arg_periapsis_deg: 90.0,
            mean_anomaly_deg: 0.0,
            ..Default::default()
        };
        let p_peri = el.position_bevy_m(&MOON, el.epoch_jd);
        assert!((p_peri.length() - a * (1.0 - e)).abs() < 1.0);
        let half_period_days = 0.5 * el.period_s(GM_MOON) / 86_400.0;
        let p_apo = el.position_bevy_m(&MOON, el.epoch_jd + half_period_days);
        assert!((p_apo.length() - a * (1.0 + e)).abs() < 1.0);
        // ω=90° with i>0 puts periapsis at +Y (north) and apoapsis south — the
        // ELFO "apolune dwells over the south pole" shape.
        assert!(p_peri.y > 0.0, "periapsis north, got {:?}", p_peri);
        assert!(p_apo.y < 0.0, "apoapsis south, got {:?}", p_apo);
    }

    #[test]
    fn inclination_bounds_out_of_plane_motion() {
        let el = KeplerianElements {
            semi_major_axis_m: 3000.0e3,
            eccentricity: 0.0,
            inclination_deg: 30.0,
            ..Default::default()
        };
        let period_days = el.period_s(GM_MOON) / 86_400.0;
        let mut max_lat: f64 = 0.0;
        for k in 0..200 {
            let p = el.position_bevy_m(&MOON, el.epoch_jd + period_days * (k as f64) / 200.0);
            let lat = (p.y / p.length()).asin().to_degrees();
            max_lat = max_lat.max(lat.abs());
        }
        assert!(
            (max_lat - 30.0).abs() < 0.5,
            "max |lat| {max_lat} for i=30°"
        );
    }

    const EARTH: CentralGravity = CentralGravity {
        gm: 3.986004418e14,
        j2: Some(ZonalJ2 {
            j2: 1.082_626_68e-3,
            reference_radius_m: 6_378_137.0,
        }),
    };

    /// A sun-synchronous orbit's plane turns east at the Sun's mean rate,
    /// 360°/365.2422 d ≈ 0.9856°/day.
    #[test]
    fn j2_turns_a_sun_synchronous_plane_at_the_suns_rate() {
        let el = KeplerianElements {
            semi_major_axis_m: 6_921.0e3,
            eccentricity: 0.0,
            inclination_deg: 97.6,
            ..Default::default()
        };
        let raan_deg_day = el.secular_rates(&EARTH).raan_rad_s.to_degrees() * 86_400.0;
        assert!(
            (raan_deg_day - 0.9856).abs() < 0.01,
            "RAAN drift {raan_deg_day} °/day"
        );

        // The propagated node moves with it: after 30 days the ascending
        // node's longitude has advanced by about 30 × 0.9856°.
        let node_longitude = |jd: f64| {
            let r = |t: f64| el.position_bevy_m(&EARTH, t);
            // Find the first ascending node crossing (y from − to +) at least
            // a quarter orbit after `jd`, and return its longitude in the
            // equator plane.
            let period = el.period_s(EARTH.gm) / 86_400.0;
            let start = jd + 0.25 * period;
            let steps = 2_000;
            let mut previous = r(start);
            for k in 1..=steps {
                let t = start + period * (k as f64) / (steps as f64);
                let p = r(t);
                if previous.y < 0.0 && p.y >= 0.0 {
                    // Bevy (x, y, z) = math (x, z, −y): longitude = atan2(math y, math x).
                    return (-p.z).atan2(p.x).to_degrees();
                }
                previous = p;
            }
            panic!("no ascending node within one period");
        };
        let start = node_longitude(el.epoch_jd);
        let later = node_longitude(el.epoch_jd + 30.0);
        let advanced = (later - start).rem_euclid(360.0);
        assert!(
            (advanced - 30.0 * 0.9856).abs() < 0.3,
            "node advanced {advanced}° in 30 days"
        );
    }

    #[test]
    fn without_j2_the_orbit_plane_stays_fixed() {
        let el = KeplerianElements {
            semi_major_axis_m: 6_921.0e3,
            eccentricity: 0.01,
            inclination_deg: 97.6,
            raan_deg: 40.0,
            arg_periapsis_deg: 10.0,
            ..Default::default()
        };
        let two_body = CentralGravity {
            gm: EARTH.gm,
            j2: None,
        };
        let rates = el.secular_rates(&two_body);
        assert_eq!(rates.raan_rad_s, 0.0);
        assert_eq!(rates.arg_periapsis_rad_s, 0.0);
        let n = (EARTH.gm / el.semi_major_axis_m.powi(3)).sqrt();
        assert_eq!(rates.mean_anomaly_rad_s, n);
        // A whole number of periods later, two-body motion returns to the
        // same point; J2 does not.
        let later = el.epoch_jd + 100.0 * el.period_s(EARTH.gm) / 86_400.0;
        let back =
            el.position_bevy_m(&two_body, later) - el.position_bevy_m(&two_body, el.epoch_jd);
        assert!(
            back.length() < 50.0,
            "two-body return error {}",
            back.length()
        );
        let drifted = el.position_bevy_m(&EARTH, later) - el.position_bevy_m(&EARTH, el.epoch_jd);
        assert!(drifted.length() > 10_000.0, "J2 drift {}", drifted.length());
    }
}
