//! Sampling a source raster onto a crop lattice on a body sphere.
//!
//! A crop lattice is a regular metric grid in a crop-centred
//! [`LocalProjection`] on the body's sphere: the frame `write_geo_tags` writes
//! and the terrain bake reads. The offline processor samples sources onto it
//! to write artifacts, and runtime presentation layers sample sources onto a
//! terrain's crop through the same lattice, so both place a source sample at
//! the same body latitude/longitude.

use crate::{
    GeoTransform, LocalProjection, SourceRaster, equirectangular_geographic_offset,
    orthographic_geographic_offset,
};

/// Why a lattice could not be sampled.
#[derive(Debug, Clone, PartialEq)]
pub enum CropError {
    /// The lattice parameters are not finite or not positive.
    InvalidLattice,
    /// A lattice sample lies outside the crop projection's domain.
    OutsideProjection,
    /// No lattice sample falls inside the source raster.
    NoOverlap,
    /// Sample storage does not match the declared raster dimensions.
    DimensionMismatch,
}

impl std::fmt::Display for CropError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::InvalidLattice => "invalid crop lattice",
            Self::OutsideProjection => "crop sample lies outside its projection",
            Self::NoOverlap => "crop does not overlap the source raster",
            Self::DimensionMismatch => "raster dimensions do not match its samples",
        })
    }
}

impl std::error::Error for CropError {}

impl From<CropError> for std::io::Error {
    fn from(error: CropError) -> Self {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, error)
    }
}

/// How a source value is reconstructed at a fractional source position.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFilter {
    /// Bilinear over finite neighbours; a sample with no finite neighbour
    /// weight is NaN. For continuous quantities (height, reflectance).
    Bilinear,
    /// Catmull-Rom over sixteen samples: no creases when a coarse map is
    /// stretched. Bilinear beside a missing sample. May overshoot at a cliff.
    Cubic,
    /// The nearest source sample. For categorical rasters (class maps).
    Nearest,
}

/// A regular grid of samples in a crop-centred projection on a body sphere.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CropLattice {
    /// Body sphere radius, metres.
    pub radius_m: f64,
    /// Projection origin latitude, degrees.
    pub center_lat_deg: f64,
    /// Projection origin longitude, degrees east.
    pub center_lon_deg: f64,
    /// Crop projection.
    pub projection: LocalProjection,
    /// Projected (east, north) metres of sample (0, 0), the north-west sample.
    pub origin_m: [f64; 2],
    /// Metres between neighbouring samples; columns run east, rows south.
    pub spacing_m: f64,
    /// Sample columns.
    pub columns: usize,
    /// Sample rows.
    pub rows: usize,
}

impl CropLattice {
    /// A lattice of `columns` × `rows` cell-centred samples covering the
    /// node-registered footprint of `transform` across `nodes` nodes: the
    /// texel layout of a texture draped over that DEM crop.
    pub fn cells_over(
        transform: &GeoTransform,
        nodes: usize,
        columns: usize,
        rows: usize,
    ) -> Result<Self, CropError> {
        let projection = transform.projection.ok_or(CropError::InvalidLattice)?;
        if nodes < 2 || columns == 0 || rows == 0 || columns != rows {
            return Err(CropError::InvalidLattice);
        }
        let span = transform.extent_m(nodes);
        let spacing = span / columns as f64;
        let lattice = Self {
            radius_m: transform.body_radius_m,
            center_lat_deg: transform.center_lat_deg,
            center_lon_deg: transform.center_lon_deg,
            projection,
            origin_m: [
                transform.origin_x_m + 0.5 * spacing,
                transform.origin_y_m - 0.5 * spacing,
            ],
            spacing_m: spacing,
            columns,
            rows,
        };
        lattice.validate()?;
        Ok(lattice)
    }

    fn validate(&self) -> Result<(), CropError> {
        let finite = [
            self.radius_m,
            self.center_lat_deg,
            self.center_lon_deg,
            self.origin_m[0],
            self.origin_m[1],
            self.spacing_m,
        ]
        .iter()
        .all(|value| value.is_finite());
        if !finite
            || self.radius_m <= 0.0
            || self.spacing_m <= 0.0
            || self.center_lat_deg.abs() > 90.0
            || self.columns == 0
            || self.rows == 0
        {
            return Err(CropError::InvalidLattice);
        }
        Ok(())
    }

    /// Body latitude/longitude of lattice sample `(col, row)`.
    pub fn geographic(&self, col: usize, row: usize) -> Result<[f64; 2], CropError> {
        let east = self.origin_m[0] + col as f64 * self.spacing_m;
        let north = self.origin_m[1] - row as f64 * self.spacing_m;
        match self.projection {
            LocalProjection::Equirectangular => Ok(equirectangular_geographic_offset(
                self.radius_m,
                self.center_lat_deg,
                self.center_lon_deg,
                east,
                north,
            )),
            LocalProjection::Orthographic => orthographic_geographic_offset(
                self.radius_m,
                self.center_lat_deg,
                self.center_lon_deg,
                east,
                north,
            )
            .ok_or(CropError::OutsideProjection),
        }
    }

    /// Fractional source pixel of lattice sample `(col, row)`.
    pub fn source_pixel(
        &self,
        source: &SourceRaster,
        col: usize,
        row: usize,
    ) -> Result<[f64; 2], CropError> {
        let [latitude, longitude] = self.geographic(col, row)?;
        Ok(source.pixel_at(latitude, longitude))
    }

    /// Source-pixel bounds `(x, y, width, height)` read by every lattice
    /// sample, including the neighbours of the widest filter. Every lattice sample is
    /// examined because a projection can curve the footprint. `check` runs once
    /// per row so a caller can cancel a large lattice.
    pub fn source_window<E: From<CropError>>(
        &self,
        source: &SourceRaster,
        width: u32,
        height: u32,
        mut check: impl FnMut() -> Result<(), E>,
    ) -> Result<(u32, u32, u32, u32), E> {
        self.validate()?;
        if width == 0 || height == 0 {
            return Err(CropError::DimensionMismatch.into());
        }
        let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
        let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        for row in 0..self.rows {
            check()?;
            for col in 0..self.columns {
                let [x, y] = self.source_pixel(source, col, row)?;
                if x.is_finite()
                    && y.is_finite()
                    && x >= 0.0
                    && y >= 0.0
                    && x <= (width - 1) as f64
                    && y <= (height - 1) as f64
                {
                    min_x = min_x.min(x);
                    max_x = max_x.max(x);
                    min_y = min_y.min(y);
                    max_y = max_y.max(y);
                }
            }
        }
        if !min_x.is_finite() {
            return Err(CropError::NoOverlap.into());
        }
        // One sample before and two after: what `SampleFilter::Cubic` reads.
        let x = (min_x.floor() as u32).saturating_sub(1);
        let y = (min_y.floor() as u32).saturating_sub(1);
        let end_x = ((max_x.floor() as u32).saturating_add(3)).min(width);
        let end_y = ((max_y.floor() as u32).saturating_add(3)).min(height);
        Ok((x, y, end_x - x, end_y - y))
    }

    /// Sample `samples` (`width` × `height`, row-major, NaN = no data) at every
    /// lattice sample. Lattice samples outside the source are NaN.
    pub fn sample<E: From<CropError>>(
        &self,
        source: &SourceRaster,
        samples: &[f64],
        width: usize,
        height: usize,
        filter: SampleFilter,
        mut check: impl FnMut() -> Result<(), E>,
    ) -> Result<Vec<f64>, E> {
        self.validate()?;
        if width == 0 || height == 0 || samples.len() != width.saturating_mul(height) {
            return Err(CropError::DimensionMismatch.into());
        }
        let mut out = Vec::with_capacity(self.columns * self.rows);
        for row in 0..self.rows {
            check()?;
            for col in 0..self.columns {
                let [x, y] = self.source_pixel(source, col, row)?;
                out.push(reconstruct(samples, width, height, x, y, filter));
            }
        }
        Ok(out)
    }
}

/// Weights of the samples at -1, 0, 1 and 2 for a point `t` past sample 0.
fn catmull_rom(t: f64) -> [f64; 4] {
    let (t2, t3) = (t * t, t * t * t);
    [
        0.5 * (-t + 2.0 * t2 - t3),
        0.5 * (2.0 - 5.0 * t2 + 3.0 * t3),
        0.5 * (t + 4.0 * t2 - 3.0 * t3),
        0.5 * (t3 - t2),
    ]
}

pub(crate) fn reconstruct(
    samples: &[f64],
    width: usize,
    height: usize,
    x: f64,
    y: f64,
    filter: SampleFilter,
) -> f64 {
    if !x.is_finite()
        || !y.is_finite()
        || x < 0.0
        || y < 0.0
        || x > (width - 1) as f64
        || y > (height - 1) as f64
    {
        return f64::NAN;
    }
    if filter == SampleFilter::Nearest {
        let col = (x.round() as usize).min(width - 1);
        let row = (y.round() as usize).min(height - 1);
        return samples[row * width + col];
    }
    let x0 = x.floor() as usize;
    let y0 = y.floor() as usize;
    let x1 = (x0 + 1).min(width - 1);
    let y1 = (y0 + 1).min(height - 1);
    let tx = x - x0 as f64;
    let ty = y - y0 as f64;
    if filter == SampleFilter::Cubic {
        let (wx, wy) = (catmull_rom(tx), catmull_rom(ty));
        let mut sum = 0.0;
        for (j, wy) in wy.into_iter().enumerate() {
            let row = (y0 + j).saturating_sub(1).min(height - 1);
            for (i, wx) in wx.into_iter().enumerate() {
                let col = (x0 + i).saturating_sub(1).min(width - 1);
                sum += samples[row * width + col] * wx * wy;
            }
        }
        // A missing sample among the sixteen makes the sum NaN: use the four.
        if sum.is_finite() {
            return sum;
        }
    }
    let mut sum = 0.0;
    let mut weight = 0.0;
    for (index, w) in [
        (y0 * width + x0, (1.0 - tx) * (1.0 - ty)),
        (y0 * width + x1, tx * (1.0 - ty)),
        (y1 * width + x0, (1.0 - tx) * ty),
        (y1 * width + x1, tx * ty),
    ] {
        let value = samples[index];
        if value.is_finite() {
            sum += value * w;
            weight += w;
        }
    }
    if weight > 1e-12 {
        sum / weight
    } else {
        f64::NAN
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Datum, RasterProjection};

    fn identity_source(radius: f64) -> SourceRaster {
        SourceRaster {
            datum: Datum::sphere(radius),
            pixel_size: [1.0, 1.0],
            origin: [-50.0, 50.0],
            false_origin: [0.0, 0.0],
            projection: RasterProjection::Equirectangular {
                parallel_deg: 0.0,
                latitude_deg: 0.0,
                longitude_deg: 0.0,
            },
        }
    }

    #[test]
    fn cubic_keeps_samples_and_planes_and_has_no_creases() {
        let bumps: Vec<f64> = (0..64).map(|i| f64::from(i * 37 % 11)).collect();
        let at = |samples: &[f64], x, y| reconstruct(samples, 8, 8, x, y, SampleFilter::Cubic);
        assert!((at(&bumps, 3.0, 4.0) - bumps[4 * 8 + 3]).abs() < 1e-12);
        let plane: Vec<f64> = (0..64).map(|i| f64::from(2 * (i % 8) + i / 8)).collect();
        assert!((at(&plane, 3.3, 4.6) - 11.2).abs() < 1e-12);
        // The slope is the same on both sides of a sample.
        let slope = |x: f64| (at(&bumps, x + 1e-6, 4.4) - at(&bumps, x - 1e-6, 4.4)) / 2e-6;
        assert!((slope(3.0 - 1e-5) - slope(3.0 + 1e-5)).abs() < 1e-2);
        // Beside a missing sample the four nearest decide.
        let mut hole = plane;
        hole[2 * 8 + 2] = f64::NAN;
        assert!((at(&hole, 3.3, 3.6) - 10.2).abs() < 1e-12);
    }

    #[test]
    fn cell_lattice_covers_the_dem_footprint_at_texel_centres() {
        let radius = 1_737_400.0;
        let transform = GeoTransform::centred_square(100.0, 101, radius, 0.0, 0.0);
        let lattice = CropLattice::cells_over(&transform, 101, 4, 4).unwrap();
        assert_eq!(lattice.spacing_m, 25.0);
        assert_eq!(lattice.origin_m, [-37.5, 37.5]);
        let source = identity_source(radius);
        let [x, y] = lattice.source_pixel(&source, 0, 0).unwrap();
        assert!(
            (x - 12.5).abs() < 1e-6 && (y - 12.5).abs() < 1e-6,
            "{x} {y}"
        );
    }

    #[test]
    fn nearest_preserves_classes_and_bilinear_skips_no_data() {
        let source = identity_source(1_737_400.0);
        let mut samples: Vec<f64> = (0..101 * 101).map(|i| (i % 101) as f64).collect();
        samples[47 * 101 + 47] = f64::NAN;
        let transform = GeoTransform::centred_square(10.0, 11, 1_737_400.0, 0.0, 0.0);
        let lattice = CropLattice::cells_over(&transform, 11, 2, 2).unwrap();
        let ok = || Ok::<(), CropError>(());
        let nearest = lattice
            .sample(&source, &samples, 101, 101, SampleFilter::Nearest, ok)
            .unwrap();
        assert!(nearest.iter().all(|value| value.fract() == 0.0));
        let bilinear = lattice
            .sample(&source, &samples, 101, 101, SampleFilter::Bilinear, ok)
            .unwrap();
        assert!(bilinear.iter().all(|value| value.is_finite()));
        let outside = GeoTransform::centred_square(10.0, 11, 1_737_400.0, 10.0, 10.0);
        let lattice = CropLattice::cells_over(&outside, 11, 2, 2).unwrap();
        assert_eq!(
            lattice.source_window(&source, 101, 101, ok),
            Err(CropError::NoOverlap)
        );
    }
}
