//! One decoded georeferenced band, sampled at geographic points.
//!
//! [`GeoRaster`] holds a single-band GeoTIFF in memory with its projection, so
//! a consumer can read the value under any latitude/longitude without a DEM
//! terrain or a crop lattice. Declared no-data becomes `NaN` at decode
//! ([`crate::nodata_to_nan`]); a point outside the raster or over no-data has
//! no value.

use std::io::Cursor;

use crate::{SampleFilter, SourceRaster, crop::reconstruct};

/// Largest band held in memory for sampling, samples.
pub const MAX_HELD_SAMPLES: u64 = 8192 * 8192;

/// Why a band could not be held as a [`GeoRaster`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RasterError {
    /// The bytes are not a TIFF the decoder reads.
    Decode(String),
    /// The TIFF has no supported georeferencing.
    NotGeoreferenced(String),
    /// The band holds more samples than the caller admits.
    TooLarge { samples: u64, limit: u64 },
}

impl std::fmt::Display for RasterError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Decode(error) => write!(f, "decoding the raster: {error}"),
            Self::NotGeoreferenced(error) => write!(f, "the raster is not georeferenced: {error}"),
            Self::TooLarge { samples, limit } => {
                write!(
                    f,
                    "the raster holds {samples} samples, more than the {limit} admitted"
                )
            }
        }
    }
}

impl std::error::Error for RasterError {}

/// A decoded single-band georeferenced raster.
#[derive(Debug, Clone, PartialEq)]
pub struct GeoRaster {
    source: SourceRaster,
    width: usize,
    height: usize,
    samples: Vec<f64>,
    metadata: Vec<(String, String)>,
}

impl GeoRaster {
    /// Decode the first band of a GeoTIFF, refusing one larger than
    /// `max_samples` before its pixels are read.
    pub fn decode(bytes: &[u8], max_samples: u64) -> Result<Self, RasterError> {
        let mut decoder = tiff::decoder::Decoder::new(Cursor::new(bytes))
            .map_err(|error| RasterError::Decode(error.to_string()))?;
        let source = crate::read_source_raster(&mut decoder)
            .map_err(|error| RasterError::NotGeoreferenced(error.to_string()))?
            .ok_or_else(|| RasterError::NotGeoreferenced("no projection is declared".into()))?;
        let (width, height) = decoder
            .dimensions()
            .map_err(|error| RasterError::Decode(error.to_string()))?;
        let samples = u64::from(width) * u64::from(height);
        if samples > max_samples {
            return Err(RasterError::TooLarge {
                samples,
                limit: max_samples,
            });
        }
        let metadata = crate::composite::read_gdal_metadata(&mut decoder);
        let (width, height, samples) = crate::decode_gray_f64(Cursor::new(bytes))
            .map_err(|error| RasterError::Decode(error.to_string()))?;
        Ok(Self {
            source,
            width,
            height,
            samples,
            metadata,
        })
    }

    /// The raster's projection and datum.
    pub fn source(&self) -> &SourceRaster {
        &self.source
    }

    /// The raster's `GDAL_METADATA` items, in order.
    pub fn metadata(&self) -> &[(String, String)] {
        &self.metadata
    }

    /// Samples per row.
    pub fn width(&self) -> usize {
        self.width
    }

    /// Rows.
    pub fn height(&self) -> usize {
        self.height
    }

    /// The value at a geographic point in the raster's own datum, or `None`
    /// outside the raster or over no-data. [`SampleFilter::Bilinear`] weighs
    /// only neighbours that hold data; [`SampleFilter::Nearest`] keeps class
    /// values intact.
    pub fn sample(
        &self,
        latitude_deg: f64,
        longitude_deg: f64,
        filter: SampleFilter,
    ) -> Option<f64> {
        let [mut x, y] = self.source.pixel_at(latitude_deg, longitude_deg);
        // A geographic column wraps eastward from the first pixel centre; the
        // western half of the first column is a full turn back.
        if matches!(self.source.projection, crate::RasterProjection::Geographic) {
            let turn = 360.0 / self.source.pixel_size[0];
            if x >= self.width as f64 - 0.5 && x - turn >= -0.5 {
                x -= turn;
            }
        }
        // Pixel centres are at integer coordinates, so a pixel's area reaches
        // half a pixel past them: the raster covers `-0.5..width - 0.5`. The
        // outer half pixel takes the edge pixel's value.
        let inside = |v: f64, n: usize| v >= -0.5 && v < n as f64 - 0.5;
        if !(inside(x, self.width) && inside(y, self.height)) {
            return None;
        }
        let x = x.clamp(0.0, (self.width - 1) as f64);
        let y = y.clamp(0.0, (self.height - 1) as f64);
        let value = reconstruct(&self.samples, self.width, self.height, x, y, filter);
        value.is_finite().then_some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use geotiff_core::geokeys::{
        GEOGRAPHIC_TYPE, GT_MODEL_TYPE, GT_RASTER_TYPE, GeoKeyDirectory, GeoKeyValue,
    };
    use geotiff_core::tags::{
        TAG_GEO_ASCII_PARAMS, TAG_GEO_DOUBLE_PARAMS, TAG_GEO_KEY_DIRECTORY, TAG_MODEL_PIXEL_SCALE,
        TAG_MODEL_TIEPOINT,
    };
    use tiff::encoder::{TiffEncoder, colortype};
    use tiff::tags::Tag;

    /// A 4 × 3 geographic band of 1° pixels, upper-left corner at 10 N 20 E,
    /// value `10 * row + col`, with sample (3, 2) declared no-data.
    fn band() -> Vec<u8> {
        let mut keys = GeoKeyDirectory::new();
        keys.set(GT_MODEL_TYPE, GeoKeyValue::Short(2));
        keys.set(GT_RASTER_TYPE, GeoKeyValue::Short(1));
        keys.set(GEOGRAPHIC_TYPE, GeoKeyValue::Short(4326));
        let (directory, doubles, ascii) = keys.serialize().unwrap();
        let mut bytes = Vec::new();
        {
            let mut encoder = TiffEncoder::new(Cursor::new(&mut bytes)).unwrap();
            let mut image = encoder.new_image::<colortype::Gray32Float>(4, 3).unwrap();
            let dir = image.encoder();
            dir.write_tag(Tag::Unknown(TAG_MODEL_PIXEL_SCALE), &[1.0, 1.0, 0.0][..])
                .unwrap();
            dir.write_tag(
                Tag::Unknown(TAG_MODEL_TIEPOINT),
                &[0.0, 0.0, 0.0, 20.0, 10.0, 0.0][..],
            )
            .unwrap();
            if !doubles.is_empty() {
                dir.write_tag(Tag::Unknown(TAG_GEO_DOUBLE_PARAMS), &doubles[..])
                    .unwrap();
            }
            if !ascii.is_empty() {
                dir.write_tag(Tag::Unknown(TAG_GEO_ASCII_PARAMS), ascii.as_str())
                    .unwrap();
            }
            dir.write_tag(Tag::Unknown(TAG_GEO_KEY_DIRECTORY), &directory[..])
                .unwrap();
            dir.write_tag(Tag::Unknown(crate::GDAL_NODATA_TAG), "-9999")
                .unwrap();
            let mut samples: Vec<f32> = (0..12).map(|i| (10 * (i / 4) + i % 4) as f32).collect();
            samples[11] = -9999.0;
            image.write_data(&samples).unwrap();
        }
        bytes
    }

    #[test]
    fn values_come_from_the_pixel_under_a_point_and_no_data_has_none() {
        let raster = GeoRaster::decode(&band(), 64).unwrap();
        assert_eq!((raster.width(), raster.height()), (4, 3));
        // Pixel centres sit half a degree inside the upper-left corner.
        assert_eq!(raster.sample(9.5, 20.5, SampleFilter::Nearest), Some(0.0));
        assert_eq!(raster.sample(8.5, 22.5, SampleFilter::Nearest), Some(12.0));
        // Halfway between (row 0, col 1) and (row 1, col 1).
        assert_eq!(raster.sample(9.0, 21.5, SampleFilter::Bilinear), Some(6.0));
        // No-data is no value, and bilinear leans on the neighbours that hold data.
        assert_eq!(raster.sample(7.5, 23.5, SampleFilter::Nearest), None);
        assert_eq!(raster.sample(7.5, 23.0, SampleFilter::Bilinear), Some(22.0));
        // The outer half of an edge pixel is still that pixel.
        assert_eq!(raster.sample(9.9, 20.1, SampleFilter::Bilinear), Some(0.0));
        assert_eq!(raster.sample(7.1, 23.9, SampleFilter::Nearest), None);
        // Outside the raster.
        assert_eq!(raster.sample(20.0, 21.0, SampleFilter::Bilinear), None);
        assert_eq!(raster.sample(9.5, 24.1, SampleFilter::Bilinear), None);
    }

    #[test]
    fn a_band_over_the_limit_or_without_georeferencing_is_refused() {
        assert_eq!(
            GeoRaster::decode(&band(), 11),
            Err(RasterError::TooLarge {
                samples: 12,
                limit: 11
            })
        );
        let mut plain = Vec::new();
        {
            let mut encoder = TiffEncoder::new(Cursor::new(&mut plain)).unwrap();
            encoder
                .write_image::<colortype::Gray32Float>(2, 2, &[0.0; 4])
                .unwrap();
        }
        assert!(matches!(
            GeoRaster::decode(&plain, 64),
            Err(RasterError::NotGeoreferenced(_))
        ));
    }
}
