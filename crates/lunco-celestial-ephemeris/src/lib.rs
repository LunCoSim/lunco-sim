//! # lunco-celestial-ephemeris
//!
//! Analytic planetary position provider for `lunco-celestial`.
//!
//! This crate is the heavy half of the celestial split: it pulls in
//! `celestial-ephemeris` (VSOP2013 + ELP/MPP02), `celestial-time`, and
//! `celestial-core` from maintained upstream Celestial. Native positions use
//! ICRS astronomical units; this adapter converts them into the application's
//! typed ecliptic frame at the provider boundary.
//!
//! Apps that need analytic planetary positions add [`EphemerisPlugin`]. USD
//! scene animation remains authored as ordinary xform time samples.

use bevy::math::DVec3;
use bevy::prelude::*;
use bevy::tasks::AsyncComputeTaskPool;
use celestial_core::matrix::Vector3;
use celestial_ephemeris::{earth::Vsop2013Earth, moon::ElpMpp02Moon, planets::Vsop2013Emb};
use celestial_time::julian::JulianDate;
use celestial_time::scales::tdb::TDB;
use lunco_celestial::ephemeris_id::{EARTH, EARTH_MOON_BARYCENTER, MOON, SUN};
use lunco_celestial::frames::{EclipticAu, IcrfAu};

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

/// The place [`sun_azimuth_elevation_deg`] is asked about.
pub use lunco_celestial::Geodetic;
use lunco_celestial::ephemeris::{EphemerisProvider, EphemerisResource};

/// Reuses the small analytic body set when frame consumers ask for the same
/// exact ephemeris sample during one render/physics transaction.
#[derive(Default)]
struct EpochPositionCache {
    epoch_bits: Option<u64>,
    positions: HashMap<i32, Option<EclipticAu>>,
    /// Native heliocentric ICRF samples shared by the Earth/EMB/Moon formulas.
    /// Keep the library's f64 operands so reuse never changes conversion order.
    heliocentric_icrf: HashMap<i32, Option<Vector3>>,
    /// The Moon's native geocentric sample, including a failed evaluation.
    geocentric_moon_icrf: Option<Option<Vector3>>,
}

impl EpochPositionCache {
    fn get_or_evaluate(
        &mut self,
        body_id: i32,
        epoch_jd: f64,
        evaluate: impl FnOnce(&mut Self) -> Option<EclipticAu>,
    ) -> Option<EclipticAu> {
        let epoch_bits = epoch_jd.to_bits();
        if self.epoch_bits != Some(epoch_bits) {
            self.epoch_bits = Some(epoch_bits);
            self.positions.clear();
            self.heliocentric_icrf.clear();
            self.geocentric_moon_icrf = None;
        }
        if let Some(position) = self.positions.get(&body_id) {
            return *position;
        }
        let position = evaluate(self);
        self.positions.insert(body_id, position);
        position
    }

    /// Reuse a native analytical operand only within the current exact epoch.
    /// Missing evaluations stay missing until the epoch changes.
    fn heliocentric_or_evaluate(
        &mut self,
        body_id: i32,
        evaluate: impl FnOnce() -> Option<Vector3>,
    ) -> Option<Vector3> {
        *self
            .heliocentric_icrf
            .entry(body_id)
            .or_insert_with(evaluate)
    }

    fn geocentric_moon_or_evaluate(
        &mut self,
        evaluate: impl FnOnce() -> Option<Vector3>,
    ) -> Option<Vector3> {
        *self.geocentric_moon_icrf.get_or_insert_with(evaluate)
    }
}

/// The two series that every position is made of.
struct Series {
    emb: Vsop2013Emb,
    moon: ElpMpp02Moon,
}

impl Series {
    fn emb(&self, epoch_jd: f64) -> Option<Vector3> {
        self.emb.heliocentric_position(&tdb(epoch_jd)).ok()
    }

    fn moon(&self, epoch_jd: f64) -> Option<Vector3> {
        let _span = bevy::log::info_span!("celestial_ephemeris_elp_mpp02").entered();
        self.moon.geocentric_position(&tdb(epoch_jd)).ok()
    }
}

fn tdb(epoch_jd: f64) -> TDB {
    TDB::from_julian_date(JulianDate::new(epoch_jd, 0.0))
}

/// The series at an announced epoch. Whoever needs a value first evaluates it: the thread
/// that prepares it, or the caller if that thread has not come to it. The other one waits.
struct AnticipatedEpoch {
    epoch_jd: f64,
    emb: OnceLock<Option<Vector3>>,
    moon: OnceLock<Option<Vector3>>,
}

/// Concrete implementation of the analytic [`EphemerisProvider`].
pub struct CelestialEphemerisProvider {
    series: Arc<Series>,
    /// The epoch announced last.
    anticipated: Mutex<Option<Arc<AnticipatedEpoch>>>,
    /// Parent relationships from the canonical body catalog.
    parents: HashMap<i32, i32>,
    /// Same-epoch consumers share ELP/MPP02 and VSOP evaluations.
    position_cache: Mutex<EpochPositionCache>,
}

/// The parent tree, straight out of the body registry — no second copy.
fn parents_from_registry() -> HashMap<i32, i32> {
    lunco_celestial::CelestialBodyRegistry::default_system()
        .bodies
        .iter()
        .filter_map(|b| b.parent_id.map(|p| (b.ephemeris_id, p)))
        .collect()
}

impl CelestialEphemerisProvider {
    /// Build the analytic provider with the canonical body's parent tree.
    pub fn new() -> Self {
        Self {
            series: Arc::new(Series {
                emb: Vsop2013Emb,
                moon: ElpMpp02Moon::new(),
            }),
            anticipated: Mutex::default(),
            parents: parents_from_registry(),
            position_cache: Mutex::default(),
        }
    }
}

impl Default for CelestialEphemerisProvider {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod position_cache_tests {
    use super::*;

    #[test]
    fn geocentric_operand_is_shared_with_exact_epoch_and_failure_lifetime() {
        let mut cache = EpochPositionCache::default();
        let calls = std::cell::Cell::new(0);
        let epoch = 2_461_395.5_f64;
        let native = Vector3::new(f64::from_bits(1), -0.0, 1.2345678901234567);
        for body in [EARTH, MOON] {
            let actual = cache
                .get_or_evaluate(body, epoch, |cache| {
                    let position = cache.geocentric_moon_or_evaluate(|| {
                        calls.set(calls.get() + 1);
                        Some(native)
                    })?;
                    Some(EclipticAu::new(DVec3::new(
                        position.x, position.y, position.z,
                    )))
                })
                .unwrap()
                .raw();
            assert_eq!(
                actual.to_array().map(f64::to_bits),
                native.to_array().map(f64::to_bits)
            );
        }
        assert_eq!(calls.get(), 1);
        let next = f64::from_bits(epoch.to_bits() + 1);
        for body in [MOON, EARTH] {
            assert!(
                cache
                    .get_or_evaluate(body, next, |cache| {
                        let _ = cache.geocentric_moon_or_evaluate(|| {
                            calls.set(calls.get() + 1);
                            None
                        })?;
                        Some(EclipticAu::ZERO)
                    })
                    .is_none()
            );
        }
        assert_eq!(
            calls.get(),
            2,
            "a missing same-epoch operand is not retried"
        );
        cache.get_or_evaluate(MOON, epoch, |cache| {
            let _ = cache.geocentric_moon_or_evaluate(|| {
                calls.set(calls.get() + 1);
                Some(native)
            })?;
            Some(EclipticAu::ZERO)
        });
        assert_eq!(calls.get(), 3, "returning to an older epoch recomputes");
    }

    #[test]
    fn shared_operands_preserve_native_bits_across_callers() {
        let earth = Vsop2013Earth::new();
        let moon = ElpMpp02Moon::new();
        let cases = [625_295.0, 2_451_545.0, 2_461_395.5, 2_816_795.0].map(|epoch| {
            let tdb = TDB::from_julian_date(JulianDate::new(epoch, 0.0));
            let emb = Vsop2013Emb.heliocentric_position(&tdb).unwrap();
            let earth = earth.heliocentric_position(&tdb).unwrap();
            let moon = moon.geocentric_position(&tdb).unwrap();
            let convert =
                |p: Vector3| equatorial_to_ecliptic(IcrfAu::new(DVec3::new(p.x, p.y, p.z)));
            let earth = convert(earth - emb);
            (
                epoch,
                [
                    (
                        MOON,
                        (convert(moon) + earth).raw().to_array().map(f64::to_bits),
                    ),
                    (EARTH, earth.raw().to_array().map(f64::to_bits)),
                    (
                        EARTH_MOON_BARYCENTER,
                        convert(emb).raw().to_array().map(f64::to_bits),
                    ),
                    (SUN, [0.0_f64.to_bits(); 3]),
                ],
            )
        });
        let provider = CelestialEphemerisProvider::new();
        std::thread::scope(|scope| {
            for reverse in [false, true, false, true] {
                let provider = &provider;
                let cases = &cases;
                scope.spawn(move || {
                    for (epoch, samples) in cases {
                        for index in 0..samples.len() {
                            let (body, expected) = samples[if reverse {
                                samples.len() - 1 - index
                            } else {
                                index
                            }];
                            let actual = provider
                                .position(body, *epoch)
                                .unwrap()
                                .raw()
                                .to_array()
                                .map(f64::to_bits);
                            assert_eq!(actual, expected, "body {body}, epoch {epoch}");
                        }
                    }
                });
            }
        });
    }

    #[test]
    fn an_anticipated_epoch_gives_the_same_bits() {
        AsyncComputeTaskPool::get_or_init(|| bevy::tasks::TaskPool::new());
        let bits = |provider: &CelestialEphemerisProvider, epoch| {
            [EARTH_MOON_BARYCENTER, EARTH, MOON].map(|body| {
                let position = provider.position(body, epoch).unwrap().raw();
                position.to_array().map(f64::to_bits)
            })
        };
        let anticipating = CelestialEphemerisProvider::new();
        for step in 0..32 {
            let epoch = 2_461_395.5 + f64::from(step) / 5_184_000.0;
            anticipating.anticipate(epoch + 1.0 / 5_184_000.0);
            if step % 4 == 0 {
                anticipating.anticipate(epoch);
            }
            assert_eq!(
                bits(&anticipating, epoch),
                bits(&CelestialEphemerisProvider::new(), epoch)
            );
        }
    }

    #[test]
    fn native_epoch_ranges_remain_independent() {
        let provider = CelestialEphemerisProvider::new();
        for epoch in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            for body in [SUN, EARTH_MOON_BARYCENTER, EARTH, MOON] {
                assert!(provider.position(body, epoch).is_none());
            }
        }
        let epoch = 3_000_000.0;
        assert!(provider.position(EARTH_MOON_BARYCENTER, epoch).is_some());
        assert!(provider.position(EARTH, epoch).is_none());
        assert!(provider.position(MOON, epoch).is_none());
        assert!(provider.position(EARTH_MOON_BARYCENTER, epoch).is_some());
        assert!(provider.position(i32::MAX, epoch).is_none());
    }

    /// Measures exact-epoch native work and the complete provider composition.
    #[test]
    #[ignore = "manual native ephemeris composition measurement"]
    fn native_composition_benchmark() {
        let provider = CelestialEphemerisProvider::new();
        let earth = Vsop2013Earth::new();
        let epochs = (0..256)
            .map(|sample| 2_461_395.5 + f64::from(sample) / 86_400.0)
            .collect::<Vec<_>>();
        let emb_read = |tdb: &TDB| Vsop2013Emb.heliocentric_position(tdb).ok();
        let earth_read = |tdb: &TDB| earth.heliocentric_position(tdb).ok();
        for (name, read) in [
            ("emb", &emb_read as &dyn Fn(&TDB) -> Option<Vector3>),
            ("earth", &earth_read),
        ] {
            let began = std::time::Instant::now();
            for &epoch in &epochs {
                let tdb = TDB::from_julian_date(JulianDate::new(epoch, 0.0));
                let _ = std::hint::black_box(read(&tdb).unwrap());
            }
            println!(
                "NATIVE_EPHEMERIS owner={name} samples=256 elapsed_ns={}",
                began.elapsed().as_nanos()
            );
        }
        let began = std::time::Instant::now();
        for &epoch in &epochs {
            let _ = std::hint::black_box(provider.moon_geocentric_icrs_au(epoch).unwrap());
        }
        println!(
            "NATIVE_EPHEMERIS owner=moon samples=256 elapsed_ns={}",
            began.elapsed().as_nanos()
        );
        let began = std::time::Instant::now();
        let mut fingerprint = [0_u64; 3];
        for &epoch in &epochs {
            let moon = provider.position(MOON, epoch).unwrap().raw();
            for (bits, value) in fingerprint.iter_mut().zip(moon.to_array()) {
                assert!(value.is_finite());
                *bits = bits.rotate_left(1) ^ value.to_bits();
            }
        }
        println!(
            "NATIVE_EPHEMERIS owner=provider samples=256 elapsed_ns={} fingerprint={fingerprint:?}",
            began.elapsed().as_nanos()
        );
    }

    #[test]
    fn position_cache_reuses_exact_epoch_results_and_replaces_stale_epoch() {
        let mut cache = EpochPositionCache::default();
        let mut evaluations = 0;
        let epoch = 2_451_545.0;
        let expected = Some(EclipticAu::new(DVec3::new(1.0, 2.0, 3.0)));

        let first = cache.get_or_evaluate(MOON, epoch, |_| {
            evaluations += 1;
            expected
        });
        let repeated = cache.get_or_evaluate(MOON, epoch, |_| {
            evaluations += 1;
            expected
        });

        assert_eq!(first.map(EclipticAu::raw), expected.map(EclipticAu::raw));
        assert_eq!(repeated.map(EclipticAu::raw), expected.map(EclipticAu::raw));
        assert_eq!(evaluations, 1, "same-epoch Moon work must be reused");

        let next_epoch = epoch + 1.0;
        let next = cache.get_or_evaluate(MOON, next_epoch, |_| {
            evaluations += 1;
            None
        });
        let repeated_missing = cache.get_or_evaluate(MOON, next_epoch, |_| {
            evaluations += 1;
            expected
        });

        assert!(next.is_none());
        assert!(repeated_missing.is_none());
        assert_eq!(evaluations, 2, "a new epoch recomputes, including None");
    }

    #[test]
    fn native_samples_are_shared_across_bodies_only_at_the_exact_epoch() {
        let mut cache = EpochPositionCache::default();
        let evaluations = std::cell::Cell::new(0);
        let epoch = 2_461_395.5_f64;
        let native = Vector3::new(f64::from_bits(1), -0.0, 1.2345678901234567);
        let read = |cache: &mut EpochPositionCache| {
            let p = cache.heliocentric_or_evaluate(EARTH_MOON_BARYCENTER, || {
                evaluations.set(evaluations.get() + 1);
                Some(native)
            })?;
            Some(EclipticAu::new(DVec3::new(p.x, p.y, p.z)))
        };
        let first = cache.get_or_evaluate(EARTH, epoch, read).unwrap().raw();
        let second = cache.get_or_evaluate(MOON, epoch, read).unwrap().raw();
        assert_eq!(evaluations.get(), 1);
        for (actual, expected) in first
            .to_array()
            .into_iter()
            .zip([native.x, native.y, native.z])
        {
            assert_eq!(actual.to_bits(), expected.to_bits());
        }
        assert_eq!(
            first.to_array().map(f64::to_bits),
            second.to_array().map(f64::to_bits)
        );

        let adjacent = f64::from_bits(epoch.to_bits() + 1);
        cache.get_or_evaluate(EARTH, adjacent, read).unwrap();
        assert_eq!(
            evaluations.get(),
            2,
            "one epoch ULP invalidates native operands"
        );
        let missing = |cache: &mut EpochPositionCache| {
            let _ = cache.heliocentric_or_evaluate(EARTH, || {
                evaluations.set(evaluations.get() + 1);
                None
            })?;
            Some(EclipticAu::ZERO)
        };
        assert!(cache.get_or_evaluate(MOON, adjacent, missing).is_none());
        assert!(
            cache
                .get_or_evaluate(EARTH_MOON_BARYCENTER, adjacent, missing)
                .is_none()
        );
        assert_eq!(
            evaluations.get(),
            3,
            "missing native operands are not retried"
        );
        cache.get_or_evaluate(EARTH, epoch, read).unwrap();
        assert_eq!(
            evaluations.get(),
            4,
            "returning to an older epoch also recomputes"
        );
    }
}

/// Rotate an **equatorial / ICRS** rectangular vector into **ecliptic J2000**
/// (rotation about +X by the J2000 mean obliquity).
///
/// The typed ICRF input and ecliptic output keep provider coordinates aligned
/// with downstream geodesy. The obliquity is shared with the IAU pole transform.
pub fn equatorial_to_ecliptic(p: IcrfAu) -> EclipticAu {
    let epsilon = lunco_celestial::iau::OBLIQUITY_J2000_DEG.to_radians();
    let (sin_e, cos_e) = libm::sincos(epsilon);
    let p = p.raw();
    EclipticAu::new(DVec3::new(
        p.x,
        p.y * cos_e + p.z * sin_e,
        -p.y * sin_e + p.z * cos_e,
    ))
}

impl CelestialEphemerisProvider {
    fn anticipated(&self, epoch_jd: f64) -> Option<Arc<AnticipatedEpoch>> {
        self.anticipated
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
            .filter(|next| next.epoch_jd.to_bits() == epoch_jd.to_bits())
    }

    /// Return no position when the analytical library cannot evaluate this epoch.
    fn emb_heliocentric(&self, epoch_jd: f64) -> Option<Vector3> {
        let position = match self.anticipated(epoch_jd) {
            Some(next) => *next.emb.get_or_init(|| self.series.emb(epoch_jd)),
            None => self.series.emb(epoch_jd),
        };
        if position.is_none() {
            bevy::log::warn_once!(
                "[ephemeris] VSOP2013 EMB evaluation failed — Earth and Moon will not be placed."
            );
        }
        position
    }

    fn earth_heliocentric(emb: Vector3, moon: Vector3) -> Option<Vector3> {
        Vsop2013Earth::heliocentric_position_from_samples(emb, moon).ok().or_else(|| {
            bevy::log::warn_once!(
                "[ephemeris] native Earth position composition failed — Earth and Moon will not be placed."
            );
            None
        })
    }

    fn moon_geocentric_icrs_au(&self, epoch_jd: f64) -> Option<Vector3> {
        let position = match self.anticipated(epoch_jd) {
            Some(next) => *next.moon.get_or_init(|| self.series.moon(epoch_jd)),
            None => self.series.moon(epoch_jd),
        };
        if position.is_none() {
            bevy::log::warn_once!(
                "[ephemeris] ELP/MPP02 Moon evaluation failed — the Moon will not be placed."
            );
        }
        position
    }
}

impl EphemerisProvider for CelestialEphemerisProvider {
    fn parent_id(&self, body_id: i32) -> Option<i32> {
        self.parents.get(&body_id).copied()
    }

    fn position(&self, body_id: i32, epoch_jd: f64) -> Option<EclipticAu> {
        if !epoch_jd.is_finite() {
            return None;
        }
        if body_id == SUN {
            return Some(EclipticAu::ZERO);
        }
        let mut cache = self
            .position_cache
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        cache.get_or_evaluate(body_id, epoch_jd, |cache| {
            self.evaluate_position(body_id, epoch_jd, cache)
        })
    }

    fn anticipate(&self, epoch_jd: f64) {
        let Some(pool) = AsyncComputeTaskPool::try_get().filter(|pool| pool.thread_num() > 0)
        else {
            return;
        };
        if !epoch_jd.is_finite() || self.anticipated(epoch_jd).is_some() {
            return;
        }
        let next = Arc::new(AnticipatedEpoch {
            epoch_jd,
            emb: OnceLock::new(),
            moon: OnceLock::new(),
        });
        *self
            .anticipated
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(next.clone());
        let series = self.series.clone();
        pool.spawn(async move {
            next.emb.get_or_init(|| series.emb(epoch_jd));
            next.moon.get_or_init(|| series.moon(epoch_jd));
        })
        .detach();
    }

    fn maximum_angular_rate_rad_per_day(&self) -> f64 {
        std::f64::consts::TAU / 27.321_661
    }
}

impl CelestialEphemerisProvider {
    fn evaluate_position(
        &self,
        body_id: i32,
        epoch_jd: f64,
        cache: &mut EpochPositionCache,
    ) -> Option<EclipticAu> {
        let _span = bevy::log::info_span!("celestial_ephemeris_position", body_id).entered();
        match body_id {
            EARTH_MOON_BARYCENTER => {
                let p = cache.heliocentric_or_evaluate(EARTH_MOON_BARYCENTER, || {
                    self.emb_heliocentric(epoch_jd)
                })?;
                Some(equatorial_to_ecliptic(IcrfAu::new(DVec3::new(
                    p.x, p.y, p.z,
                ))))
            }
            EARTH => {
                let p_emb = cache.heliocentric_or_evaluate(EARTH_MOON_BARYCENTER, || {
                    self.emb_heliocentric(epoch_jd)
                })?;
                let p_m_geo =
                    cache.geocentric_moon_or_evaluate(|| self.moon_geocentric_icrs_au(epoch_jd))?;
                let p_earth = cache
                    .heliocentric_or_evaluate(EARTH, || Self::earth_heliocentric(p_emb, p_m_geo))?;
                Some(equatorial_to_ecliptic(IcrfAu::new(DVec3::new(
                    p_earth.x - p_emb.x,
                    p_earth.y - p_emb.y,
                    p_earth.z - p_emb.z,
                ))))
            }
            MOON => {
                let p_m_geo =
                    cache.geocentric_moon_or_evaluate(|| self.moon_geocentric_icrs_au(epoch_jd))?;
                let p_m_geo_au = equatorial_to_ecliptic(IcrfAu::new(DVec3::new(
                    p_m_geo.x, p_m_geo.y, p_m_geo.z,
                )));

                let p_emb = cache.heliocentric_or_evaluate(EARTH_MOON_BARYCENTER, || {
                    self.emb_heliocentric(epoch_jd)
                })?;
                let p_earth = cache
                    .heliocentric_or_evaluate(EARTH, || Self::earth_heliocentric(p_emb, p_m_geo))?;
                let p_earth_rel_emb = equatorial_to_ecliptic(IcrfAu::new(DVec3::new(
                    p_earth.x - p_emb.x,
                    p_earth.y - p_emb.y,
                    p_earth.z - p_emb.z,
                )));

                Some(p_m_geo_au + p_earth_rel_emb)
            }
            other_id => {
                bevy::log::warn_once!("[ephemeris] no analytic position for NAIF id {other_id}.");
                None
            }
        }
    }
}

/// Where the Sun stands in the sky of a place on a body: azimuth in degrees
/// clockwise from north (`0..360`) and elevation in degrees above the local
/// horizon. `body` is the NAIF id of the body the place is on (399 Earth, 301
/// Moon), `site` its latitude, longitude and height, and `epoch_jd` the moment
/// as a Julian date in TDB. The direction is geometric, on the spherical body
/// of the catalog. `None` when the body is not in the catalog or the analytic
/// theories have no position for it at that epoch.
pub fn sun_azimuth_elevation_deg(body: i32, site: &Geodetic, epoch_jd: f64) -> Option<(f64, f64)> {
    let registry = lunco_celestial::CelestialBodyRegistry::default_system();
    let direction = lunco_celestial::site_direction_to_body(
        &CelestialEphemerisProvider::new(),
        registry.get(body)?,
        site,
        SUN,
        epoch_jd,
    )?;
    Some(lunco_celestial::site_direction_azimuth_elevation_deg(
        direction,
    ))
}

#[cfg(test)]
mod sun_at_site_tests {
    use super::*;

    /// 2024-06-21 14:00:00 UTC as a Julian date in TDB: the UTC Julian date
    /// 2460483.0833333 plus TT − UTC = 69.184 s (37 leap seconds + 32.184 s).
    const JD_TDB_2024_06_21_14H_UTC: f64 = 2_460_483.084_134_074;

    /// Angle in degrees between two sky directions given as azimuth/elevation.
    fn separation_deg(a: (f64, f64), b: (f64, f64)) -> f64 {
        let unit = |(azimuth, elevation): (f64, f64)| {
            let (azimuth, elevation) = (azimuth.to_radians(), elevation.to_radians());
            DVec3::new(
                elevation.cos() * azimuth.sin(),
                elevation.sin(),
                -elevation.cos() * azimuth.cos(),
            )
        };
        unit(a).angle_between(unit(b)).to_degrees()
    }

    /// JPL Horizons (DE441), observer table of the Sun (target 10), quantity 4
    /// "apparent azimuth and elevation", airless, for the topocentric site
    /// `coord@399` at east longitude −78.5°, latitude 0°, altitude 0 km, at
    /// 2024-Jun-21 14:00 UT: azimuth 60.121969°, elevation 37.019706°.
    ///
    /// The catalog turns the Earth by the IAU/WGCCRE linear prime meridian in
    /// TDB, which does not follow UT1, so the place is off by the drift of
    /// TT − UT1 since J2000 and by the rounding of that model: under 0.1° of
    /// rotation in this decade.
    #[test]
    fn sun_from_an_earth_site_matches_jpl_horizons() {
        let published = (60.121_969, 37.019_706);
        let computed = sun_azimuth_elevation_deg(
            EARTH,
            &Geodetic::new(0.0, -78.5, 0.0),
            JD_TDB_2024_06_21_14H_UTC,
        )
        .expect("the analytic theories cover 2024");
        let error = separation_deg(computed, published);
        assert!(
            error < 0.15,
            "Sun at {computed:?} is {error:.4}° from the published {published:?}"
        );
    }

    /// JPL Horizons (DE441), the same table for the lunar site `coord@301` at
    /// east longitude 3.6584°, latitude 26.0371°, altitude 0 km (MEAN_ME axes),
    /// at 2024-Jun-21 14:00 UT: azimuth 187.346012°, elevation 65.309435°.
    #[test]
    fn sun_from_a_moon_site_matches_jpl_horizons() {
        let published = (187.346_012, 65.309_435);
        let computed = sun_azimuth_elevation_deg(
            MOON,
            &Geodetic::new(26.0371, 3.6584, 0.0),
            JD_TDB_2024_06_21_14H_UTC,
        )
        .expect("the analytic theories cover 2024");
        let error = separation_deg(computed, published);
        assert!(
            error < 0.05,
            "Sun at {computed:?} is {error:.4}° from the published {published:?}"
        );
    }

    #[test]
    fn a_body_outside_the_catalog_has_no_sun_position() {
        assert!(
            sun_azimuth_elevation_deg(
                999_999,
                &Geodetic::new(0.0, 0.0, 0.0),
                JD_TDB_2024_06_21_14H_UTC
            )
            .is_none()
        );
    }
}

#[cfg(test)]
mod frame_tests {
    use super::*;
    use lunco_celestial::{CelestialBodyRegistry, Geodetic, solar_tangent_frame};

    /// Shared coordinate conversion used by the provider's consumers.
    use lunco_celestial::coords::ecliptic_to_bevy;

    /// End-to-end frame check: with the provider's equatorial→ecliptic
    /// conversion and the tilt-aware geodesy, the sun's elevation at the
    /// Shackleton site must stay GRAZING (bounded by the moon axis tilt +
    /// site colatitude, ~±2.5°) and must actually rise above +1° at some
    /// epoch within a year.
    #[test]
    fn shackleton_sun_stays_grazing_and_gets_lit_epochs() {
        let provider = CelestialEphemerisProvider::new();
        let registry = CelestialBodyRegistry::default_system();
        let moon = registry
            .bodies
            .iter()
            .find(|b| b.ephemeris_id == 301)
            .unwrap();
        let site = Geodetic::new(-89.45, -136.7, 1200.0);

        let mut best = (0.0_f64, f64::MIN);
        for step in 0..=(366 * 4) {
            let jd = 2461228.5 + step as f64 * 0.25; // 6 h steps from 2026-07-07
            let p_moon = provider
                .global_position(MOON, jd)
                .expect("VSOP/ELP always have the Moon");
            let center_m = ecliptic_to_bevy(p_moon).raw();
            let frame = solar_tangent_frame(moon, &site, center_m, jd);
            let to_sun = ecliptic_to_bevy(-p_moon).normalize().raw();
            let elev_deg = to_sun.dot(frame.up).clamp(-1.0, 1.0).asin().to_degrees();
            assert!(
                elev_deg.abs() < 2.5,
                "polar sun must graze (|elev| < 2.5°), got {elev_deg:.2}° at JD {jd:.2}"
            );
            if elev_deg > best.1 {
                best = (jd, elev_deg);
            }
        }
        println!(
            "best lit epoch: JD {:.2} (elevation {:.3}°)",
            best.0, best.1
        );
        assert!(
            best.1 > 1.0,
            "Shackleton should reach >1° sun elevation within a year; best {:.3}°",
            best.1
        );
    }

    /// The tidally locked Moon keeps the sub-Earth point near lunar longitude
    /// zero, allowing for optical libration.
    #[test]
    fn moon_near_side_faces_earth_across_epochs() {
        use lunco_celestial::{body_fixed_to_geodetic, body_rotation};

        let provider = CelestialEphemerisProvider::new();
        let registry = CelestialBodyRegistry::default_system();
        let moon = registry
            .bodies
            .iter()
            .find(|b| b.ephemeris_id == 301)
            .unwrap();

        let mut worst = (0.0_f64, 0.0_f64);
        // ~14 months at 11-day steps: samples every phase of the libration cycle.
        for step in 0..40 {
            let jd = 2_451_545.0 + step as f64 * 11.0;

            // Earth as seen from the Moon, in the engine (ecliptic-Bevy) frame.
            let to_earth = ecliptic_to_bevy(
                provider.global_position(EARTH, jd).expect("Earth")
                    - provider.global_position(MOON, jd).expect("Moon"),
            )
            .normalize()
            .raw();

            // Into the Moon's body-fixed frame → the sub-Earth geodetic point.
            let body_fixed = body_rotation(moon, jd).inverse() * to_earth;
            let sub_earth = body_fixed_to_geodetic(body_fixed, 1.0);

            // Longitude is the one the missing W₀ destroyed. (Latitude librates
            // ±6.7° too, from the 1.54° pole tilt + the 5.1° orbit inclination.)
            let lon = sub_earth.lon_deg;
            assert!(
                lon.abs() < 10.0,
                "the sub-Earth point must stay near lunar lon 0 (tidal lock; \
                 optical libration is ±8°), got {lon:.2}° at JD {jd:.1} — \
                 ≈38° means the W₀ prime-meridian epoch went missing again"
            );
            assert!(
                sub_earth.lat_deg.abs() < 10.0,
                "sub-Earth latitude librates ±6.7°, got {:.2}° at JD {jd:.1}",
                sub_earth.lat_deg
            );
            if lon.abs() > worst.1.abs() {
                worst = (jd, lon);
            }
        }
        println!(
            "worst sub-Earth longitude: {:.2}° at JD {:.1}",
            worst.1, worst.0
        );

        // And it must genuinely LIBRATE, not be pinned at 0 by a degenerate
        // model that happens to satisfy the bound.
        assert!(
            worst.1.abs() > 1.0,
            "the sub-Earth longitude should librate by several degrees; \
             |max| was only {:.3}°",
            worst.1.abs()
        );
    }
}

/// Install the analytic planetary provider for the celestial contract.
///
/// ```ignore
/// app.add_plugins(lunco_celestial_spatial::CelestialPlugin)
///    .add_plugins(lunco_celestial_ephemeris::EphemerisPlugin);
/// ```
pub struct EphemerisPlugin;

impl Plugin for EphemerisPlugin {
    fn build(&self, app: &mut App) {
        app.insert_resource(EphemerisResource {
            provider: Arc::new(CelestialEphemerisProvider::new()),
        });
    }
}
