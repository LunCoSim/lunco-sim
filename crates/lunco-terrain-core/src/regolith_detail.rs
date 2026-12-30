//! Repeatable lunar regolith detail rasters, synthesized from surface statistics.
//!
//! One periodic height field carries every sub-DEM scale of the ground: a
//! self-affine (fractal) roughness spectrum, an equilibrium population of small
//! impact craters at mixed degradation states, and a power-law population of
//! partly buried clods. The tangent normal, the horizon (ambient occlusion and
//! the directional horizon the renderer casts sun shadows from), roughness and
//! albedo tone are all derived from that one field, so the colour, shading,
//! shadow and occlusion of a crater or clod always agree with its shape.
//!
//! The renderer samples the result through ordinary mipmapped textures. Mip
//! filtering removes each spatial band continuously as it falls below a pixel,
//! so there are no separately faded noise bands and no per-band transitions.
//!
//! Every output tiles seamlessly: the spectrum is synthesized on the discrete
//! torus, and crater, clod and occlusion evaluation wrap around the tile edges.
//! The bake is a pure function of [`RegolithDetailSpec`]; equal specs produce
//! byte-identical rasters.
//!
//! Statistics used by [`RegolithDetailSpec::lunar`]:
//! - crater equilibrium density `N(>D) = 10^-1.1 · D^-2` per m² (D in metres),
//!   the small-crater saturation level observed on mature mare surfaces;
//! - depth/diameter from 0.2 (fresh bowl) down to about 0.02 (degraded), with
//!   most craters degraded, as in Apollo surface photography;
//! - clod/rock cumulative density `N(>D) ∝ D^-2.2`, about ten fragments per
//!   m² larger than 1 cm, the Surveyor-site fragment counts;
//! - Hurst exponent 0.8 for the regolith roughness spectrum, high-passed at
//!   0.5 m with an RMS slope of 0.08 at texel scale.

use std::f64::consts::PI;

/// Bump this when the synthesis math or raster layout changes so cached bakes
/// keyed by it are invalidated.
pub const REGOLITH_DETAIL_REVISION: u32 = 4;

/// Repeat width of the lunar regolith detail. Wide enough to hold craters up to
/// about two metres, which meets the resolution of a typical site DEM.
pub const LUNAR_REGOLITH_TILE_M: f64 = 8.0;

/// Horizon search radius. Covers the shadow a wall of the largest detail
/// crater casts across its floor.
const HORIZON_REACH_M: f64 = 1.0;

/// Parameters of one regolith detail bake. All lengths are terrain-local metres.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RegolithDetailSpec {
    /// Texels per side. Must be a power of two of at least 64.
    pub res: usize,
    /// Physical width of one repeat.
    pub tile_size_m: f64,
    /// Seed of the realization.
    pub seed: u64,
    /// Hurst exponent of the self-affine roughness spectrum (0 < H < 1).
    pub hurst: f64,
    /// RMS slope (rise over run) of the fractal roughness at texel resolution.
    pub roughness_rms_slope: f64,
    /// Longest wavelength the fractal roughness carries. Longer relief belongs to
    /// craters and the site DEM; a Gaussian field there reads as smooth swells
    /// once the fine grain is filtered away.
    pub roughness_max_wavelength_m: f64,
    /// Crater cumulative density coefficient `c` in `N(>D) = c · D^-2` per m².
    pub crater_density: f64,
    /// Smallest crater diameter, in texels.
    pub crater_min_texels: f64,
    /// Largest crater diameter as a fraction of the tile width.
    pub crater_max_fraction: f64,
    /// Clod cumulative density `N(>clod_min_diameter_m)` per m².
    pub clod_density: f64,
    /// Smallest clod diameter.
    pub clod_min_diameter_m: f64,
    /// Largest clod diameter.
    pub clod_max_diameter_m: f64,
    /// Cumulative clod size exponent `b` in `N(>D) ∝ D^-b`.
    pub clod_size_exponent: f64,
    /// Linear albedo of mature regolith; the tone raster is scaled around it.
    pub mature_albedo: f64,
    /// Perceptual roughness of fine regolith powder.
    pub powder_roughness: f64,
    /// Perceptual roughness of exposed clods.
    pub clod_roughness: f64,
}

impl RegolithDetailSpec {
    /// Mature lunar mare regolith at the given resolution, one
    /// [`LUNAR_REGOLITH_TILE_M`] repeat wide.
    pub fn lunar(res: usize) -> Self {
        Self {
            res,
            tile_size_m: LUNAR_REGOLITH_TILE_M,
            seed: 0x4c55_4e43_4f52_4547,
            hurst: 0.8,
            roughness_rms_slope: 0.08,
            roughness_max_wavelength_m: 0.5,
            crater_density: libm::pow(10f64, -1.1),
            crater_min_texels: 5.0,
            crater_max_fraction: 0.28,
            clod_density: 10.0,
            clod_min_diameter_m: 0.01,
            clod_max_diameter_m: 0.25,
            clod_size_exponent: 2.2,
            mature_albedo: 0.12,
            powder_roughness: 0.92,
            clod_roughness: 0.62,
        }
    }

    fn validate(&self) {
        assert!(
            self.res >= 64 && self.res.is_power_of_two(),
            "regolith detail resolution must be a power of two of at least 64, got {}",
            self.res
        );
        assert!(
            self.tile_size_m.is_finite() && self.tile_size_m > 0.0,
            "regolith detail tile size must be finite and positive"
        );
        assert!(
            self.hurst > 0.0 && self.hurst < 1.0,
            "regolith Hurst exponent must lie in (0, 1)"
        );
        assert!(
            self.roughness_max_wavelength_m > 2.0 * self.texel_size_m()
                && self.roughness_max_wavelength_m <= self.tile_size_m,
            "regolith roughness wavelength must lie between two texels and the tile width"
        );
        assert!(
            self.clod_min_diameter_m > 0.0 && self.clod_max_diameter_m > self.clod_min_diameter_m,
            "regolith clod size range must be positive and increasing"
        );
    }

    /// Physical spacing between adjacent texel centres.
    pub fn texel_size_m(&self) -> f64 {
        self.tile_size_m / self.res as f64
    }
}

/// The baked rasters, row-major, `res × res` RGBA8 each. Row index increases
/// with texture `v`; column index with texture `u`.
#[derive(Clone, Debug, PartialEq)]
pub struct RegolithDetailMaps {
    pub res: usize,
    /// sRGB-encoded grey reflectance; alpha 255.
    pub albedo_srgb: Vec<u8>,
    /// Tangent-space normal (`+u`, `+v`, up) encoded as `n · 0.5 + 0.5`; alpha 255.
    pub normal: Vec<u8>,
    /// R = perceptual roughness, G = ambient occlusion, B/A = first horizon
    /// harmonic `(a, b)` encoded as `x · 0.5 + 0.5` (see [`horizon_fields`]).
    pub surface: Vec<u8>,
    /// Mean linear luminance of `albedo_srgb` after quantization.
    pub albedo_mean_linear: f32,
}

impl RegolithDetailMaps {
    /// The three rasters and the mean, one after the other: how a web worker
    /// sends a bake and how the browser stores it.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.albedo_srgb.len() * 3 + 4);
        bytes.extend_from_slice(&self.albedo_srgb);
        bytes.extend_from_slice(&self.normal);
        bytes.extend_from_slice(&self.surface);
        bytes.extend_from_slice(&self.albedo_mean_linear.to_le_bytes());
        bytes
    }

    /// Read [`Self::to_bytes`] of a bake at `res`; `None` for any other content.
    pub fn from_bytes(res: usize, bytes: &[u8]) -> Option<Self> {
        let raster = res.checked_mul(res)?.checked_mul(4)?;
        let (rasters, mean) = bytes.split_at_checked(raster.checked_mul(3)?)?;
        let albedo_mean_linear = f32::from_le_bytes(mean.try_into().ok()?);
        if !(albedo_mean_linear.is_finite() && albedo_mean_linear > 0.0) {
            return None;
        }
        Some(Self {
            res,
            albedo_srgb: rasters[..raster].to_vec(),
            normal: rasters[raster..2 * raster].to_vec(),
            surface: rasters[2 * raster..].to_vec(),
            albedo_mean_linear,
        })
    }
}

/// Synthesize the regolith detail rasters for `spec`.
pub fn bake_regolith_detail(spec: &RegolithDetailSpec) -> RegolithDetailMaps {
    spec.validate();
    let n = spec.res;
    let texel = spec.texel_size_m();
    let mut rng = SplitMix64(spec.seed);

    let mut height = fractal_height(spec, &mut rng);
    let mut tone = vec![0.0f64; n * n];
    let mut clod = vec![0.0f64; n * n];
    stamp_craters(spec, &mut rng, &mut height, &mut tone);
    stamp_clods(spec, &mut rng, &mut height, &mut tone, &mut clod);

    let normals = tangent_normals(&height, n, texel);
    let horizon = horizon_fields(&height, n, texel);

    let mut albedo_srgb = Vec::with_capacity(n * n * 4);
    let mut normal = Vec::with_capacity(n * n * 4);
    let mut surface = Vec::with_capacity(n * n * 4);
    let mut luminance_sum = 0.0f64;
    for i in 0..n * n {
        let linear = (spec.mature_albedo * libm::exp(tone[i])).clamp(0.0, 1.0);
        let encoded = unit_u8(linear_to_srgb(linear));
        luminance_sum += srgb_to_linear(f64::from(encoded) / 255.0);
        albedo_srgb.extend_from_slice(&[encoded, encoded, encoded, 255]);

        let [x, y, z] = normals[i];
        normal.extend_from_slice(&[
            unit_u8(x * 0.5 + 0.5),
            unit_u8(y * 0.5 + 0.5),
            unit_u8(z * 0.5 + 0.5),
            255,
        ]);

        let roughness =
            spec.powder_roughness + (spec.clod_roughness - spec.powder_roughness) * clod[i];
        let [ao, a, b] = horizon[i];
        surface.extend_from_slice(&[
            unit_u8(roughness),
            unit_u8(ao),
            unit_u8(a * 0.5 + 0.5),
            unit_u8(b * 0.5 + 0.5),
        ]);
    }
    RegolithDetailMaps {
        res: n,
        albedo_srgb,
        normal,
        surface,
        albedo_mean_linear: (luminance_sum / (n * n) as f64) as f32,
    }
}

/// Self-affine Gaussian roughness by spectral synthesis on the torus. Its 2D
/// power spectrum falls as `k^-(2 + 2H)` above the cut-on frequency set by
/// `roughness_max_wavelength_m`; a soft taper near Nyquist keeps the finest band
/// free of texel-scale aliasing. Scaled to the requested RMS slope.
fn fractal_height(spec: &RegolithDetailSpec, rng: &mut SplitMix64) -> Vec<f64> {
    let n = spec.res;
    let half = n as f64 / 2.0;
    let cut_on = spec.tile_size_m / spec.roughness_max_wavelength_m;
    let mut field = vec![(0.0f64, 0.0f64); n * n];
    for row in 0..n {
        let ky = signed_frequency(row, n);
        for col in 0..n {
            let kx = signed_frequency(col, n);
            let k = (kx * kx + ky * ky).sqrt();
            if k == 0.0 {
                continue;
            }
            let taper = libm::exp(-(k / (0.7 * half)).powi(4));
            let high_pass = 1.0 - libm::exp(-(k / cut_on).powi(4));
            let amplitude = libm::pow(k, -(1.0 + spec.hurst)) * taper * high_pass;
            let (g0, g1) = rng.gaussian_pair();
            field[row * n + col] = (amplitude * g0, amplitude * g1);
        }
    }
    fft_2d(&mut field, n);
    let mut height: Vec<f64> = field.into_iter().map(|(re, _)| re).collect();
    let texel = spec.texel_size_m();
    let slope_rms = rms_slope(&height, n, texel);
    if slope_rms > 0.0 {
        let scale = spec.roughness_rms_slope / slope_rms;
        for h in &mut height {
            *h *= scale;
        }
    }
    height
}

fn signed_frequency(index: usize, n: usize) -> f64 {
    if index <= n / 2 {
        index as f64
    } else {
        index as f64 - n as f64
    }
}

fn rms_slope(height: &[f64], n: usize, texel: f64) -> f64 {
    let mut sum = 0.0;
    for row in 0..n {
        for col in 0..n {
            let h = height[row * n + col];
            let dx = height[row * n + (col + 1) % n] - h;
            let dy = height[((row + 1) % n) * n + col] - h;
            sum += dx * dx + dy * dy;
        }
    }
    (sum / (2 * n * n) as f64).sqrt() / texel
}

/// Stamp an equilibrium crater population. Each crater is a parabolic bowl
/// with a raised rim and a decaying ejecta blanket; degraded craters are
/// shallow with softened rims. Fresh craters brighten their floor and a halo,
/// which mature as the crater degrades.
fn stamp_craters(
    spec: &RegolithDetailSpec,
    rng: &mut SplitMix64,
    height: &mut [f64],
    tone: &mut [f64],
) {
    let n = spec.res;
    let texel = spec.texel_size_m();
    let area = spec.tile_size_m * spec.tile_size_m;
    let d_min = spec.crater_min_texels * texel;
    let d_max = spec.crater_max_fraction * spec.tile_size_m;
    if d_max <= d_min {
        return;
    }
    let expected = spec.crater_density * (d_min.powi(-2) - d_max.powi(-2)) * area;
    let count = rng.poisson(expected);
    let mut craters: Vec<(f64, f64, f64, f64)> = (0..count)
        .map(|_| {
            let diameter = truncated_power_law(rng.unit(), d_min, d_max, 2.0);
            // Most craters at equilibrium are degraded; few keep a fresh bowl.
            let freshness = libm::pow(rng.unit(), 3.0);
            (
                rng.unit() * spec.tile_size_m,
                rng.unit() * spec.tile_size_m,
                diameter,
                freshness,
            )
        })
        .collect();
    // Larger craters are older on average: stamp them first so small craters
    // superpose on their walls and floors.
    craters.sort_by(|a, b| b.2.total_cmp(&a.2));

    for (cx, cy, diameter, freshness) in craters {
        let radius = 0.5 * diameter;
        let depth = diameter * (0.02 + 0.18 * freshness);
        let rim = depth * (0.12 + 0.18 * freshness);
        let reach = radius * 2.6;
        let brightening = 0.2 * freshness * freshness;
        let softness = 0.35 - 0.25 * freshness;
        for_each_wrapped_texel(n, texel, cx, cy, reach, |index, distance| {
            let r = distance / radius;
            let profile = crater_shape(r, softness);
            height[index] += depth * profile.0 + rim * profile.1;
            if brightening > 0.0 {
                let floor = (1.0 - smoothstep(0.55, 1.05, r)) * 1.0;
                let halo = (1.0 - smoothstep(1.0, 2.4, r)) * smoothstep(0.7, 1.0, r) * 0.45;
                tone[index] += brightening * (floor + halo);
            }
        });
    }
}

/// Unit crater shape at normalized radius `r`: returns (bowl term scaled by
/// depth, rim/ejecta term scaled by rim height). The bowl is parabolic inside
/// the rim and blends to the rim crest over `softness`.
fn crater_shape(r: f64, softness: f64) -> (f64, f64) {
    let inside = 1.0 - smoothstep(1.0 - softness, 1.0 + softness * 0.5, r);
    let bowl = (r * r - 1.0) * inside;
    let crest = libm::exp(-((r - 1.0) / (0.18 + softness)).powi(2));
    let ejecta = if r > 1.0 {
        r.powi(-3) * (1.0 - smoothstep(1.8, 2.6, r))
    } else {
        0.0
    };
    (bowl, crest.max(ejecta))
}

/// Scatter partly buried clods: rounded, slightly irregular mounds whose
/// exposed top replaces the ground beneath. Clods are brighter and smoother
/// than the surrounding powder.
fn stamp_clods(
    spec: &RegolithDetailSpec,
    rng: &mut SplitMix64,
    height: &mut [f64],
    tone: &mut [f64],
    clod: &mut [f64],
) {
    let n = spec.res;
    let texel = spec.texel_size_m();
    let area = spec.tile_size_m * spec.tile_size_m;
    let b = spec.clod_size_exponent;
    let expected = spec.clod_density
        * (1.0 - libm::pow(spec.clod_max_diameter_m / spec.clod_min_diameter_m, -b))
        * area;
    let count = rng.poisson(expected);
    for _ in 0..count {
        let diameter = truncated_power_law(
            rng.unit(),
            spec.clod_min_diameter_m,
            spec.clod_max_diameter_m,
            b,
        );
        let radius = 0.5 * diameter;
        if radius < 1.5 * texel {
            continue;
        }
        let cx = rng.unit() * spec.tile_size_m;
        let cy = rng.unit() * spec.tile_size_m;
        let exposed = 0.25 + 0.3 * rng.unit();
        let lobes = [rng.unit() * 2.0 * PI, rng.unit() * 2.0 * PI];
        let lobe_amp = [0.12 * rng.unit(), 0.08 * rng.unit()];
        let base = sample_wrapped(height, n, cx / texel, cy / texel);
        let brightness = 0.28 + 0.2 * rng.unit();
        for_each_wrapped_offset(n, texel, cx, cy, radius * 1.4, |index, dx, dy| {
            let angle = libm::atan2(dy, dx);
            let outline = radius
                * (1.0
                    + lobe_amp[0] * libm::cos(2.0 * angle + lobes[0])
                    + lobe_amp[1] * libm::cos(3.0 * angle + lobes[1]));
            let r = (dx * dx + dy * dy).sqrt() / outline;
            if r >= 1.0 {
                // A thin fillet of fines banked against the clod.
                let fillet = (1.0 - smoothstep(1.0, 1.4, r)) * exposed * radius * 0.25;
                height[index] = height[index].max(base + fillet);
                return;
            }
            let dome = base + exposed * radius * libm::pow((1.0 - r * r).sqrt(), 0.7);
            if dome > height[index] {
                height[index] = dome;
                let edge = 1.0 - smoothstep(0.75, 1.0, r);
                clod[index] = clod[index].max(edge);
                tone[index] += brightness * edge;
            }
        });
    }
}

/// Inverse CDF of a cumulative power law `N(>D) ∝ D^-b` truncated to
/// `[min, max]`.
fn truncated_power_law(u: f64, min: f64, max: f64, b: f64) -> f64 {
    let a = libm::pow(min, -b);
    let z = libm::pow(max, -b);
    libm::pow(a - u * (a - z), -1.0 / b).clamp(min, max)
}

/// Visit every texel within `reach` of a point, wrapping around the tile, and
/// pass its flat index and shortest toroidal distance.
fn for_each_wrapped_texel(
    n: usize,
    texel: f64,
    cx: f64,
    cy: f64,
    reach: f64,
    mut visit: impl FnMut(usize, f64),
) {
    for_each_wrapped_offset(n, texel, cx, cy, reach, |index, dx, dy| {
        visit(index, (dx * dx + dy * dy).sqrt());
    });
}

fn for_each_wrapped_offset(
    n: usize,
    texel: f64,
    cx: f64,
    cy: f64,
    reach: f64,
    mut visit: impl FnMut(usize, f64, f64),
) {
    let span = (reach / texel).ceil() as i64;
    let centre_col = (cx / texel - 0.5).round() as i64;
    let centre_row = (cy / texel - 0.5).round() as i64;
    let size = n as i64;
    let reach_sq = reach * reach;
    for drow in -span..=span {
        let row = centre_row + drow;
        let dy = (row as f64 + 0.5) * texel - cy;
        if dy * dy > reach_sq {
            continue;
        }
        let wrapped_row = row.rem_euclid(size) as usize;
        for dcol in -span..=span {
            let col = centre_col + dcol;
            let dx = (col as f64 + 0.5) * texel - cx;
            if dx * dx + dy * dy > reach_sq {
                continue;
            }
            visit(wrapped_row * n + col.rem_euclid(size) as usize, dx, dy);
        }
    }
}

/// The texel that `position` texels from the first edge falls in, on the torus.
fn wrapped_texel(position: f64, n: usize) -> usize {
    (position.floor() as i64).rem_euclid(n as i64) as usize
}

fn sample_wrapped(field: &[f64], n: usize, col: f64, row: f64) -> f64 {
    field[wrapped_texel(row, n) * n + wrapped_texel(col, n)]
}

/// Tangent-space normals from central differences on the torus.
fn tangent_normals(height: &[f64], n: usize, texel: f64) -> Vec<[f64; 3]> {
    let mut normals = Vec::with_capacity(n * n);
    for row in 0..n {
        let up = ((row + n - 1) % n) * n;
        let down = ((row + 1) % n) * n;
        for col in 0..n {
            let left = (col + n - 1) % n;
            let right = (col + 1) % n;
            let du = (height[row * n + right] - height[row * n + left]) / (2.0 * texel);
            let dv = (height[down + col] - height[up + col]) / (2.0 * texel);
            let len = (du * du + dv * dv + 1.0).sqrt();
            normals.push([-du / len, -dv / len, 1.0 / len]);
        }
    }
    normals
}

/// Horizon of each texel: `[ambient occlusion, a, b]`.
///
/// The horizon sine `h(φ)` is found along sixteen azimuths (φ measured from
/// `+u` towards `+v`) by marching out to [`HORIZON_REACH_M`] with steps that
/// grow by a quarter each, so a clod a few texels wide still blocks the sun
/// behind it. Ambient occlusion is the cosine-weighted visible sky,
/// `mean(1 - h²)`. `(a, b)` is the first azimuthal harmonic of the horizon,
/// `h(φ) ≈ h₀ + a·cos φ + b·sin φ`; the renderer recovers `h₀` from the
/// occlusion and the harmonic (`mean(h²) ≈ h₀² + (a² + b²)/2`) and casts the
/// detail's own sun shadows from it.
fn horizon_fields(height: &[f64], n: usize, texel: f64) -> Vec<[f64; 3]> {
    const DIRECTIONS: usize = 16;
    let reach = (HORIZON_REACH_M / texel).max(4.0);
    let mut steps = vec![1.0f64];
    while let Some(&last) = steps.last() {
        let next = (last * 1.25).max(last + 1.0);
        if next > reach {
            break;
        }
        steps.push(next);
    }
    let dirs: Vec<(f64, f64)> = (0..DIRECTIONS)
        .map(|d| {
            let a = d as f64 * 2.0 * PI / DIRECTIONS as f64;
            (libm::cos(a), libm::sin(a))
        })
        .collect();
    // The column that each step of each march lands in is the same in every row.
    let mut columns = Vec::with_capacity(n * DIRECTIONS * steps.len());
    for col in 0..n {
        for &(dx, _) in &dirs {
            for &s in &steps {
                columns.push(wrapped_texel(col as f64 + 0.5 + dx * s, n));
            }
        }
    }
    let marches = DIRECTIONS * steps.len();
    let occlude_rows = |first_row: usize, out: &mut [[f64; 3]]| {
        let mut rows: Vec<&[f64]> = Vec::with_capacity(marches);
        for (local, row_out) in out.chunks_mut(n).enumerate() {
            let row = first_row + local;
            rows.clear();
            for &(_, dy) in &dirs {
                for &s in &steps {
                    let start = wrapped_texel(row as f64 + 0.5 + dy * s, n) * n;
                    rows.push(&height[start..start + n]);
                }
            }
            for (col, value) in row_out.iter_mut().enumerate() {
                let columns = &columns[col * marches..][..marches];
                let h0 = height[row * n + col];
                let mut visible = 0.0;
                let (mut a, mut b) = (0.0, 0.0);
                for ((&(dx, dy), columns), rows) in dirs
                    .iter()
                    .zip(columns.chunks_exact(steps.len()))
                    .zip(rows.chunks_exact(steps.len()))
                {
                    let mut max_sin: f64 = 0.0;
                    for ((&s, &column), heights) in steps.iter().zip(columns).zip(rows) {
                        let rise = heights[column] - h0;
                        let run = s * texel;
                        max_sin = max_sin.max(rise / (rise * rise + run * run).sqrt());
                    }
                    // Cosine-weighted sky fraction above a horizon at elevation θ: cos²θ.
                    visible += 1.0 - max_sin * max_sin;
                    a += max_sin * dx;
                    b += max_sin * dy;
                }
                let scale = 2.0 / DIRECTIONS as f64;
                *value = [visible / DIRECTIONS as f64, a * scale, b * scale];
            }
        }
    };
    let mut out = vec![[0.0f64; 3]; n * n];
    // Platforms without threads (the browser page) report no parallelism and
    // evaluate on the calling thread.
    let workers = std::thread::available_parallelism()
        .map_or(1, usize::from)
        .min(16);
    if workers <= 1 {
        occlude_rows(0, &mut out);
        return out;
    }
    let rows_per_worker = n.div_ceil(workers);
    #[allow(
        clippy::disallowed_methods,
        reason = "a page has one worker and returned above"
    )]
    std::thread::scope(|scope| {
        for (index, chunk) in out.chunks_mut(rows_per_worker * n).enumerate() {
            let occlude_rows = &occlude_rows;
            scope.spawn(move || occlude_rows(index * rows_per_worker, chunk));
        }
    });
    out
}

/// In-place 2D complex FFT (inverse sign convention irrelevant for synthesis:
/// random phases make forward and inverse statistically identical).
fn fft_2d(data: &mut [(f64, f64)], n: usize) {
    let mut line = vec![(0.0, 0.0); n];
    for row in 0..n {
        fft_1d(&mut data[row * n..(row + 1) * n]);
    }
    for col in 0..n {
        for row in 0..n {
            line[row] = data[row * n + col];
        }
        fft_1d(&mut line);
        for row in 0..n {
            data[row * n + col] = line[row];
        }
    }
}

/// Iterative radix-2 Cooley–Tukey FFT. `data.len()` must be a power of two.
fn fft_1d(data: &mut [(f64, f64)]) {
    let n = data.len();
    let mut j = 0;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j |= bit;
        if i < j {
            data.swap(i, j);
        }
    }
    let mut len = 2;
    while len <= n {
        let angle = 2.0 * PI / len as f64;
        let (w_re, w_im) = (libm::cos(angle), libm::sin(angle));
        for start in (0..n).step_by(len) {
            let (mut cur_re, mut cur_im) = (1.0, 0.0);
            for k in 0..len / 2 {
                let (a_re, a_im) = data[start + k];
                let (b_re, b_im) = data[start + k + len / 2];
                let t_re = b_re * cur_re - b_im * cur_im;
                let t_im = b_re * cur_im + b_im * cur_re;
                data[start + k] = (a_re + t_re, a_im + t_im);
                data[start + k + len / 2] = (a_re - t_re, a_im - t_im);
                let next_re = cur_re * w_re - cur_im * w_im;
                cur_im = cur_re * w_im + cur_im * w_re;
                cur_re = next_re;
            }
        }
        len <<= 1;
    }
}

fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn unit_u8(v: f64) -> u8 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8
}

fn linear_to_srgb(v: f64) -> f64 {
    if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * libm::pow(v, 1.0 / 2.4) - 0.055
    }
}

fn srgb_to_linear(v: f64) -> f64 {
    if v <= 0.040_45 {
        v / 12.92
    } else {
        libm::pow((v + 0.055) / 1.055, 2.4)
    }
}

/// Small deterministic generator; the bake must not depend on a platform RNG.
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// Uniform in `[0, 1)`.
    fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }

    fn gaussian_pair(&mut self) -> (f64, f64) {
        let u1 = 1.0 - self.unit();
        let u2 = self.unit();
        let r = (-2.0 * libm::log(u1)).sqrt();
        (r * libm::cos(2.0 * PI * u2), r * libm::sin(2.0 * PI * u2))
    }

    fn poisson(&mut self, mean: f64) -> usize {
        if mean <= 0.0 {
            return 0;
        }
        if mean > 64.0 {
            let (g, _) = self.gaussian_pair();
            return (mean + g * mean.sqrt()).round().max(0.0) as usize;
        }
        let limit = libm::exp(-mean);
        let mut product = self.unit();
        let mut count = 0;
        while product > limit {
            product *= self.unit();
            count += 1;
        }
        count
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn small_spec() -> RegolithDetailSpec {
        RegolithDetailSpec {
            tile_size_m: 1.0,
            ..RegolithDetailSpec::lunar(128)
        }
    }

    #[test]
    fn bake_is_deterministic_and_complete() {
        let a = bake_regolith_detail(&small_spec());
        let b = bake_regolith_detail(&small_spec());
        assert_eq!(a, b);
        for raster in [&a.albedo_srgb, &a.normal, &a.surface] {
            assert_eq!(raster.len(), 128 * 128 * 4);
        }
    }

    #[test]
    fn maps_round_trip_through_bytes_and_refuse_other_content() {
        let maps = bake_regolith_detail(&small_spec());
        let bytes = maps.to_bytes();
        assert_eq!(RegolithDetailMaps::from_bytes(128, &bytes), Some(maps));
        assert_eq!(RegolithDetailMaps::from_bytes(64, &bytes), None);
        assert_eq!(
            RegolithDetailMaps::from_bytes(128, &bytes[..bytes.len() - 1]),
            None
        );
        assert_eq!(RegolithDetailMaps::from_bytes(128, &[]), None);
    }

    #[test]
    fn fft_round_trips() {
        let mut rng = SplitMix64(7);
        let original: Vec<(f64, f64)> = (0..64).map(|_| (rng.unit(), rng.unit())).collect();
        let mut data = original.clone();
        fft_1d(&mut data);
        for v in &mut data {
            v.1 = -v.1;
        }
        fft_1d(&mut data);
        for (got, want) in data.iter().zip(&original) {
            assert!((got.0 / 64.0 - want.0).abs() < 1e-12);
            assert!((-got.1 / 64.0 - want.1).abs() < 1e-12);
        }
    }

    #[test]
    fn fractal_matches_requested_slope_and_tiles() {
        let spec = small_spec();
        let height = fractal_height(&spec, &mut SplitMix64(spec.seed));
        let slope = rms_slope(&height, spec.res, spec.texel_size_m());
        assert!((slope - spec.roughness_rms_slope).abs() < 1e-9);
        // The seam step is no larger than a typical interior step.
        let n = spec.res;
        let seam: f64 = (0..n)
            .map(|r| (height[r * n] - height[r * n + n - 1]).abs())
            .sum::<f64>()
            / n as f64;
        let interior: f64 = (0..n)
            .map(|r| (height[r * n + 1] - height[r * n]).abs())
            .sum::<f64>()
            / n as f64;
        assert!(seam < 3.0 * interior, "seam {seam} vs interior {interior}");
    }

    /// RMS of the height averaged over `block`-texel squares, relative to the
    /// RMS of the full field: the share of relief longer than the block.
    fn swell_fraction(height: &[f64], n: usize, block: usize) -> f64 {
        let mean = height.iter().sum::<f64>() / height.len() as f64;
        let total = height.iter().map(|h| (h - mean).powi(2)).sum::<f64>() / height.len() as f64;
        let blocks = n / block;
        let mut swell = 0.0;
        for by in 0..blocks {
            for bx in 0..blocks {
                let mut sum = 0.0;
                for y in 0..block {
                    for x in 0..block {
                        sum += height[(by * block + y) * n + bx * block + x];
                    }
                }
                swell += (sum / (block * block) as f64 - mean).powi(2);
            }
        }
        (swell / (blocks * blocks) as f64 / total).sqrt()
    }

    #[test]
    fn fractal_roughness_carries_no_swells_beyond_its_wavelength() {
        let spec = RegolithDetailSpec::lunar(256);
        let block = (spec.roughness_max_wavelength_m * 2.0 / spec.texel_size_m()) as usize;
        let cut = fractal_height(&spec, &mut SplitMix64(spec.seed));
        let unfiltered_spec = RegolithDetailSpec {
            roughness_max_wavelength_m: spec.tile_size_m,
            ..spec.clone()
        };
        let unfiltered = fractal_height(&unfiltered_spec, &mut SplitMix64(spec.seed));
        let cut_swell = swell_fraction(&cut, spec.res, block);
        let unfiltered_swell = swell_fraction(&unfiltered, spec.res, block);
        assert!(cut_swell < 0.1, "metre-scale swells remain: {cut_swell}");
        assert!(
            unfiltered_swell > 0.5,
            "fixture lost its long-wave relief: {unfiltered_swell}"
        );
    }

    #[test]
    fn crater_population_follows_equilibrium_density() {
        let spec = RegolithDetailSpec::lunar(512);
        let d_min = spec.crater_min_texels * spec.texel_size_m();
        let d_max = spec.crater_max_fraction * spec.tile_size_m;
        let expected = spec.crater_density * (d_min.powi(-2) - d_max.powi(-2)) * 64.0;
        // About 0.08 / D² per m²: hundreds of small craters per 64 m².
        assert!(expected > 300.0 && expected < 2000.0, "{expected}");
    }

    #[test]
    fn outputs_are_physical() {
        let maps = bake_regolith_detail(&small_spec());
        let mean = maps.albedo_mean_linear;
        assert!((0.10..0.2).contains(&mean), "mean albedo {mean}");
        for px in maps.normal.chunks(4) {
            let z = f64::from(px[2]) / 255.0 * 2.0 - 1.0;
            assert!(z > 0.0, "normal points below the surface");
        }
        let ao_mean: f64 = maps
            .surface
            .chunks(4)
            .map(|px| f64::from(px[1]) / 255.0)
            .sum::<f64>()
            / (128.0 * 128.0);
        assert!((0.6..1.0).contains(&ao_mean), "ao mean {ao_mean}");
    }

    #[test]
    fn horizon_harmonic_points_at_the_raised_side() {
        // A ridge along v at u = 0.6 m on a flat 1 m tile: texels west of it
        // see a high horizon towards +u, texels east of it towards -u.
        let n = 128;
        let texel = 1.0 / n as f64;
        let height: Vec<f64> = (0..n * n)
            .map(|i| {
                let u = ((i % n) as f64 + 0.5) * texel;
                0.05 * (-((u - 0.6) / 0.02).powi(2)).exp()
            })
            .collect();
        let horizon = horizon_fields(&height, n, texel);
        let west = horizon[64 * n + (0.5 / texel) as usize];
        let east = horizon[64 * n + (0.7 / texel) as usize];
        assert!(west[1] > 0.1 && west[2].abs() < 1e-9, "west {west:?}");
        assert!(east[1] < -0.1 && east[2].abs() < 1e-9, "east {east:?}");
        assert!(west[0] < 1.0 && east[0] < 1.0);
        // Half a tile away the wrapped ridge rises equally on both sides.
        let opposite = horizon[64 * n + (0.1 / texel) as usize];
        assert!(opposite[1].abs() < 0.02, "opposite {opposite:?}");
    }

    #[test]
    fn power_law_sampling_stays_in_range() {
        for i in 0..100 {
            let d = truncated_power_law(i as f64 / 100.0, 0.01, 0.2, 2.5);
            assert!((0.01..=0.2).contains(&d));
        }
    }
}
