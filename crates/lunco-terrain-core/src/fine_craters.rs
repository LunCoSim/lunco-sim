//! **Fine craters** — small craters and hummocks that are shaded for every pixel and are also part of the ground.
//!
//! The population is a function of place: one try per cell of a lattice, by a 32-bit hash. `fine_craters.wesl`
//! evaluates the same function with the same hash, so a crater that is drawn is the crater a wheel meets, whatever
//! mesh, map or picture resolution is in use. Here it gives heights: to the contact ground, down to what its lattice
//! resolves, and to the drawn mesh, down to what a tile resolves. The shader alone gives its slopes, so meshes and
//! maps must leave it out of their normals ([`HeightModifier::shaded_per_pixel`]).
//!
//! **Keep in step with `assets/shaders/fine_craters.wesl`**: hash, profile and size classes.

use std::sync::Arc;

use crate::modifier::{HeightModifier, SamplingPurpose};
use crate::overzoom::nyquist_fade;

/// A crater ends this many rim radii from its centre.
pub const REACH: f64 = 1.5;
/// Cells are this many times the largest radius of their size class.
const CELL: f64 = 4.0;
/// Most size classes evaluated; each is half as large as the one before.
const CLASSES: u32 = 12;
/// Height of the raised rim as a part of the depth of a fresh crater.
const LIP: f64 = 0.22;
/// Shortest wave of the hummocks (m) and the step between waves.
const SWELL_SHORTEST: f64 = 0.16;
const SWELL_STEP: f64 = 0.47;

/// A strip that stays free of craters with a radius above `max_radius`: `radius` metres around the line `from`–`to`.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct ClearStrip {
    pub from: [f64; 2],
    pub to: [f64; 2],
    /// 0 = no strip.
    pub radius: f64,
    pub max_radius: f64,
}

/// The population. All lengths in metres; radii are rim radii.
#[derive(Debug, Clone, PartialEq)]
pub struct FineCraters {
    /// The low 24 bits count.
    pub seed: u32,
    /// Chance that a cell of a size class holds a crater, 0 to 1.
    pub density: f64,
    pub max_radius: f64,
    pub min_radius: f64,
    /// Depth over radius of the oldest and of the freshest crater.
    pub depth_old: f64,
    pub depth_fresh: f64,
    /// Exponent of the age draw: higher leaves fewer fresh ones.
    pub freshness: f64,
    /// Steepness of each wave of the hummocks, and their longest wave.
    pub swell_slope: f64,
    pub swell_wave: f64,
    pub clear: [ClearStrip; 2],
    /// Shortest wavelength the consumer samples; 0 = all.
    pub min_wavelength: f64,
    pub visual: bool,
}

impl Default for FineCraters {
    fn default() -> Self {
        Self {
            seed: 1,
            density: 0.6,
            max_radius: 12.0,
            min_radius: 0.05,
            depth_old: 0.09,
            depth_fresh: 0.40,
            freshness: 2.8,
            swell_slope: 0.05,
            swell_wave: 3.0,
            clear: [ClearStrip::default(); 2],
            min_wavelength: 0.0,
            visual: false,
        }
    }
}

/// One crater of the population.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FineCrater {
    pub center: [f64; 2],
    pub radius: f64,
    pub depth: f64,
    /// 0 old and soft, 1 fresh with a sharp rim.
    pub fresh: f64,
    /// Directions of its two- and three-lobed deviations from a circle.
    turn: [f64; 4],
}

/// Three 24-bit fractions from two cell numbers and a class (PCG3D: Jarzynski and Olano, 2020).
fn hash3(x: i32, z: i32, class: u32) -> [f64; 3] {
    let mut v =
        [x as u32, z as u32, class].map(|a| a.wrapping_mul(1_664_525).wrapping_add(1_013_904_223));
    let mix = |v: &mut [u32; 3]| {
        v[0] = v[0].wrapping_add(v[1].wrapping_mul(v[2]));
        v[1] = v[1].wrapping_add(v[2].wrapping_mul(v[0]));
        v[2] = v[2].wrapping_add(v[0].wrapping_mul(v[1]));
    };
    mix(&mut v);
    v = v.map(|a| a ^ (a >> 16));
    mix(&mut v);
    v.map(|a| f64::from(a >> 8) / 16_777_216.0)
}

impl FineCrater {
    pub fn delta_at(&self, x: f64, z: f64) -> f64 {
        let q = [
            (x - self.center[0]) / self.radius,
            (z - self.center[1]) / self.radius,
        ];
        let far = libm::hypot(q[0], q[1]);
        if far >= REACH / 0.9 {
            return 0.0;
        }
        let u = if far > 1e-9 {
            [q[0] / far, q[1] / far]
        } else {
            [1.0, 0.0]
        };
        let two = [u[0] * u[0] - u[1] * u[1], 2.0 * u[0] * u[1]];
        let three = [two[0] * u[0] - two[1] * u[1], two[1] * u[0] + two[0] * u[1]];
        let t = self.turn;
        let d = far
            * (1.0
                + 0.06 * (two[0] * t[0] + two[1] * t[1])
                + 0.035 * (three[0] * t[2] + three[1] * t[3]));
        let bowl = if d < 1.0 {
            let a = 1.0 - d * d;
            -self.depth * a * (a + (1.0 - a) * self.fresh)
        } else {
            0.0
        };
        let w = 1.0 - ((d - 1.0) / (REACH - 1.0)).powi(2);
        let lip = if w > 0.0 {
            LIP * self.fresh * self.depth * w * w * w
        } else {
            0.0
        };
        bowl + lip
    }
}

impl FineCraters {
    fn fade(&self, size: f64) -> f64 {
        nyquist_fade(
            if self.visual { 2.0 * size } else { size },
            self.min_wavelength,
        )
    }

    /// Largest and smallest radius of each size class, largest first.
    fn classes(&self) -> impl Iterator<Item = (u32, f64, f64)> + '_ {
        let least = self.min_radius.max(0.01);
        (0..CLASSES)
            .map(move |k| (k, self.max_radius * 0.5f64.powi(k as i32)))
            .take_while(move |(_, high)| self.density > 0.0 && *high > least)
            .map(move |(k, high)| (k, high, (0.5 * high).max(least)))
    }

    fn crater(&self, class: u32, cell: [i32; 2], high: f64, low: f64) -> Option<FineCrater> {
        let key = (self.seed & 0xFF_FFFF)
            .wrapping_mul(64)
            .wrapping_add(2 * class);
        let a = hash3(cell[0], cell[1], key);
        if a[0] >= self.density {
            return None;
        }
        let b = hash3(cell[0], cell[1], key + 1);
        let c = hash3(cell[0], cell[1], key + 32);
        let size = CELL * high;
        let shift = 0.37 * f64::from(class);
        let center = [
            (f64::from(cell[0]) + 0.2 + 0.6 * a[1] - shift) * size,
            (f64::from(cell[1]) + 0.2 + 0.6 * a[2] - shift) * size,
        ];
        let radius = 1.0 / ((1.0 - b[0]) / (low * low) + b[0] / (high * high)).sqrt();
        if self.clear.iter().any(|s| {
            s.radius > 0.0
                && radius > s.max_radius
                && s.distance(center) < s.radius + REACH * radius
        }) {
            return None;
        }
        let fresh = libm::pow(b[1], self.freshness);
        let (s2, c2) = libm::sincos(std::f64::consts::TAU * b[2]);
        let (s3, c3) = libm::sincos(std::f64::consts::TAU * c[0]);
        Some(FineCrater {
            center,
            radius,
            depth: radius * (self.depth_old + (self.depth_fresh - self.depth_old) * fresh),
            fresh,
            turn: [c2, s2, c3, s3],
        })
    }

    /// Craters of the population that can reach the rectangle `[min_x, min_z, max_x, max_z]`, with their weight for
    /// this consumer.
    pub fn visit(&self, rect: [f64; 4], mut each: impl FnMut(FineCrater, f64)) {
        for (class, high, low) in self.classes() {
            if self.fade(high) <= 0.0 {
                break;
            }
            let size = CELL * high;
            let at = |v: f64| (v / size + 0.37 * f64::from(class) - 0.5).floor() as i32;
            for i in at(rect[0])..=at(rect[2]) + 1 {
                for j in at(rect[1])..=at(rect[3]) + 1 {
                    if let Some(crater) = self.crater(class, [i, j], high, low) {
                        let weight = self.fade(crater.radius);
                        if weight > 0.0 {
                            each(crater, weight);
                        }
                    }
                }
            }
        }
    }

    fn swell_at(&self, x: f64, z: f64) -> f64 {
        let (mut sum, mut wave, mut k) = (0.0, self.swell_wave, 0u32);
        while self.swell_slope > 0.0 && wave >= SWELL_SHORTEST && k < 8 {
            let weight = self.fade(0.5 * wave);
            if weight <= 0.0 {
                break;
            }
            let q = [
                x / wave + 17.0 * f64::from(k),
                z / wave + 17.0 * f64::from(k),
            ];
            let i = q.map(|v| v.floor() as i32);
            let f = [q[0] - f64::from(i[0]), q[1] - f64::from(i[1])];
            let w = f.map(|v| v * v * (3.0 - 2.0 * v));
            let key = (self.seed & 0xFF_FFFF)
                .wrapping_mul(64)
                .wrapping_add(48 + k);
            let h = |a: i32, b: i32| hash3(i[0].wrapping_add(a), i[1].wrapping_add(b), key)[0];
            let near = h(0, 0) + (h(1, 0) - h(0, 0)) * w[0];
            let far = h(0, 1) + (h(1, 1) - h(0, 1)) * w[0];
            sum += weight * self.swell_slope * wave * (near + (far - near) * w[1] - 0.5);
            wave *= SWELL_STEP;
            k += 1;
        }
        sum
    }

    /// Height added at a place (m).
    pub fn delta_at(&self, x: f64, z: f64) -> f64 {
        let mut sum = self.swell_at(x, z);
        self.visit([x, z, x, z], |crater, weight| {
            sum += weight * crater.delta_at(x, z)
        });
        sum
    }

    /// Radii that are drawn but that contacts sampled every `step` metres leave out or flatten: `[from, below]`.
    /// `felt` is the smallest radius that matters to what drives here.
    pub fn missed_by_contacts(&self, step: f64, felt: f64) -> Option<[f64; 2]> {
        // `nyquist_fade` is 1 from three wavelengths on, and a wavelength is two samples.
        let whole = 6.0 * step;
        let from = self.min_radius.max(felt);
        (self.density > 0.0 && from < whole && from < self.max_radius)
            .then_some([from, whole.min(self.max_radius)])
    }
}

impl ClearStrip {
    fn distance(&self, p: [f64; 2]) -> f64 {
        let a = [p[0] - self.from[0], p[1] - self.from[1]];
        let b = [self.to[0] - self.from[0], self.to[1] - self.from[1]];
        let t =
            ((a[0] * b[0] + a[1] * b[1]) / (b[0] * b[0] + b[1] * b[1]).max(1e-9)).clamp(0.0, 1.0);
        libm::hypot(a[0] - b[0] * t, a[1] - b[1] * t)
    }
}

impl HeightModifier for FineCraters {
    fn apply(&self, x: f64, z: f64, h_in: f64) -> f64 {
        h_in + self.delta_at(x, z)
    }

    fn shaded_per_pixel(&self) -> bool {
        true
    }

    fn height_bounds(&self, rect: [f64; 4], input: [f64; 2]) -> Option<[f64; 2]> {
        if !rect.iter().chain(&input).all(|v| v.is_finite()) {
            return None;
        }
        let ratio = self.depth_old.max(self.depth_fresh);
        // The waves shrink by a fixed factor, so their sum is below that of the endless series.
        let swell = 0.5 * self.swell_slope * self.swell_wave / (1.0 - SWELL_STEP);
        let mut out = [input[0] - swell, input[1] + swell];
        let small = (rect[2] - rect[0]).max(rect[3] - rect[1]);
        for (class, high, low) in self.classes() {
            if self.fade(high) <= 0.0 {
                break;
            }
            // Four cells can reach a point. For a rectangle of few cells, ask the craters themselves.
            let (mut down, mut up) = (4.0 * ratio * high, 4.0 * LIP * ratio * high);
            let size = CELL * high;
            if small < 4.0 * size {
                (down, up) = (0.0, 0.0);
                let at = |v: f64| (v / size + 0.37 * f64::from(class) - 0.5).floor() as i32;
                for i in at(rect[0])..=at(rect[2]) + 1 {
                    for j in at(rect[1])..=at(rect[3]) + 1 {
                        let Some(c) = self.crater(class, [i, j], high, low) else {
                            continue;
                        };
                        let near = [
                            c.center[0].clamp(rect[0], rect[2]),
                            c.center[1].clamp(rect[1], rect[3]),
                        ];
                        if libm::hypot(near[0] - c.center[0], near[1] - c.center[1])
                            < REACH / 0.9 * c.radius
                        {
                            down += c.depth;
                            up += LIP * c.fresh * c.depth;
                        }
                    }
                }
            }
            out[0] -= down;
            out[1] += up;
        }
        Some([out[0].next_down(), out[1].next_up()])
    }

    fn with_min_wavelength(
        &self,
        min_wavelength: f64,
        purpose: SamplingPurpose,
    ) -> Option<Arc<dyn HeightModifier>> {
        Some(Arc::new(Self {
            min_wavelength,
            visual: purpose == SamplingPurpose::Visual,
            ..self.clone()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn population() -> FineCraters {
        FineCraters {
            seed: 5,
            ..Default::default()
        }
    }

    #[test]
    fn the_hash_is_the_one_in_the_shader() {
        // The same numbers stand in fine_craters.wesl; PCG3D of (1, 2, 3).
        let mut v = [1u32, 2, 3].map(|a| a.wrapping_mul(1_664_525).wrapping_add(1_013_904_223));
        v[0] = v[0].wrapping_add(v[1].wrapping_mul(v[2]));
        v[1] = v[1].wrapping_add(v[2].wrapping_mul(v[0]));
        v[2] = v[2].wrapping_add(v[0].wrapping_mul(v[1]));
        v = v.map(|a| a ^ (a >> 16));
        v[0] = v[0].wrapping_add(v[1].wrapping_mul(v[2]));
        assert_eq!(hash3(1, 2, 3)[0], f64::from(v[0] >> 8) / 16_777_216.0);
        let shader = include_str!("../../../assets/shaders/fine_craters.wesl");
        for number in [
            "1664525u",
            "1013904223u",
            "16777216.0",
            "0.37",
            "0.22",
            "0.47",
            "0.16",
            "0.06",
            "0.035",
        ] {
            assert!(shader.contains(number), "fine_craters.wesl lost {number}");
        }
    }

    #[test]
    fn the_ground_is_continuous() {
        let c = population();
        let step = 1e-3;
        for i in 0..200_000 {
            let x = f64::from(i) * step;
            let jump = (c.delta_at(x + step, 3.3) - c.delta_at(x, 3.3)).abs();
            assert!(jump < 3.0 * step, "a jump of {jump} m at {x}");
        }
    }

    #[test]
    fn bounds_hold_the_heights() {
        let c = population();
        for k in 0..40 {
            let (x, z, w) = (
                f64::from(k) * 7.3 - 90.0,
                f64::from(k) * -4.1,
                0.5 + f64::from(k % 7) * 6.0,
            );
            let b = c.height_bounds([x, z, x + w, z + w], [0.0; 2]).unwrap();
            for i in 0..=20 {
                for j in 0..=20 {
                    let h = c.delta_at(x + w * f64::from(i) / 20.0, z + w * f64::from(j) / 20.0);
                    assert!(b[0] <= h && h <= b[1], "{h} outside {b:?}");
                }
            }
        }
    }

    #[test]
    fn a_clear_strip_keeps_its_large_craters_out() {
        let mut c = population();
        c.clear[0] = ClearStrip {
            from: [0.0, 0.0],
            to: [80.0, 0.0],
            radius: 3.0,
            max_radius: 0.4,
        };
        let (mut inside, mut all) = (0, 0);
        c.visit([-100.0, -100.0, 100.0, 100.0], |crater, _| {
            all += 1;
            if crater.radius > 0.4
                && c.clear[0].distance(crater.center) < 3.0 + REACH * crater.radius
            {
                inside += 1;
            }
        });
        assert!(all > 1000, "found {all}");
        assert_eq!(inside, 0);
    }

    #[test]
    fn contacts_miss_what_their_lattice_cannot_hold() {
        let c = population();
        assert_eq!(c.missed_by_contacts(0.5, 0.2), Some([0.2, 3.0]));
        assert_eq!(c.missed_by_contacts(0.03, 0.2), None);
    }
}
