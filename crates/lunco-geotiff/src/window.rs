//! Copy the part of a single-band GeoTIFF that covers a latitude/longitude box
//! into a new GeoTIFF, reading only the TIFF chunks the box touches.
//!
//! With a reader that fetches byte ranges on demand, this reads a field-sized
//! window of a remote cloud-optimized GeoTIFF without downloading the scene.
//! Samples keep their type and values; the source's CRS tags, pixel scale and
//! nodata are copied, and the tiepoint moves to the window's first pixel.

use std::io::{Cursor, Read, Seek};

use tiff::decoder::{Decoder, DecodingResult, Limits};
use tiff::encoder::{TiffEncoder, colortype};
use tiff::tags::Tag;

use geotiff_core::tags::{
    TAG_GEO_ASCII_PARAMS, TAG_GEO_DOUBLE_PARAMS, TAG_GEO_KEY_DIRECTORY, TAG_MODEL_PIXEL_SCALE,
    TAG_MODEL_TIEPOINT,
};

use crate::{GDAL_NODATA_TAG, GeoReadError, read_source_raster};

/// A latitude/longitude box on the raster's body, in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeographicBox {
    /// Southern edge, degrees north.
    pub min_lat: f64,
    /// Western edge, degrees east.
    pub min_lon: f64,
    /// Northern edge, degrees north.
    pub max_lat: f64,
    /// Eastern edge, degrees east.
    pub max_lon: f64,
}

impl GeographicBox {
    /// A box with finite edges, south below north and west below east.
    pub fn validate(&self) -> Result<(), WindowError> {
        let edges = [self.min_lat, self.min_lon, self.max_lat, self.max_lon];
        if !edges.iter().all(|edge| edge.is_finite())
            || self.min_lat >= self.max_lat
            || self.min_lon >= self.max_lon
            || self.min_lat < -90.0
            || self.max_lat > 90.0
        {
            return Err(WindowError::InvalidBox(*self));
        }
        Ok(())
    }
}

/// Why a window could not be copied.
#[derive(Debug)]
pub enum WindowError {
    /// The box edges are not finite or not ordered.
    InvalidBox(GeographicBox),
    /// The source has no usable georeferencing.
    NotGeoreferenced(String),
    /// The source is not a single numeric band.
    UnsupportedSamples,
    /// The box does not overlap the raster.
    OutsideRaster,
    /// The window holds more samples than allowed.
    TooLarge { width: u32, height: u32, limit: u64 },
    /// Reading or writing the TIFF failed.
    Tiff(tiff::TiffError),
}

impl std::fmt::Display for WindowError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidBox(area) => write!(
                f,
                "window {}..{} N, {}..{} E is not a box (finite edges, south below north, west below east)",
                area.min_lat, area.max_lat, area.min_lon, area.max_lon
            ),
            Self::NotGeoreferenced(reason) => write!(f, "source is not georeferenced: {reason}"),
            Self::UnsupportedSamples => write!(f, "source is not a single numeric band"),
            Self::OutsideRaster => write!(f, "window lies outside the raster"),
            Self::TooLarge {
                width,
                height,
                limit,
            } => write!(
                f,
                "window is {width} x {height} samples, more than the {limit} allowed; choose a smaller area"
            ),
            Self::Tiff(error) => write!(f, "GeoTIFF window: {error}"),
        }
    }
}

impl std::error::Error for WindowError {}

impl From<tiff::TiffError> for WindowError {
    fn from(error: tiff::TiffError) -> Self {
        Self::Tiff(error)
    }
}

impl From<GeoReadError> for WindowError {
    fn from(error: GeoReadError) -> Self {
        Self::NotGeoreferenced(error.to_string())
    }
}

/// Source pixel window `(x, y, width, height)` that covers `area`, with one
/// sample of margin, clipped to the raster. Edges are sampled along their
/// length so a projected raster's curved image of the box is covered.
fn pixel_window<R: Read + Seek>(
    dec: &mut Decoder<R>,
    area: &GeographicBox,
) -> Result<(u32, u32, u32, u32), WindowError> {
    let source = read_source_raster(dec)?
        .ok_or_else(|| WindowError::NotGeoreferenced("no GeoTIFF tags".into()))?;
    let (width, height) = dec.dimensions()?;
    const STEPS: u32 = 16;
    let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
    let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for step in 0..=STEPS {
        let t = f64::from(step) / f64::from(STEPS);
        let lat = area.min_lat + t * (area.max_lat - area.min_lat);
        let lon = area.min_lon + t * (area.max_lon - area.min_lon);
        for (lat, lon) in [
            (area.min_lat, lon),
            (area.max_lat, lon),
            (lat, area.min_lon),
            (lat, area.max_lon),
        ] {
            let [x, y] = source.pixel_at(lat, lon);
            if !x.is_finite() || !y.is_finite() {
                return Err(WindowError::OutsideRaster);
            }
            min_x = min_x.min(x);
            min_y = min_y.min(y);
            max_x = max_x.max(x);
            max_y = max_y.max(y);
        }
    }
    let x0 = (min_x.floor() - 1.0).max(0.0);
    let y0 = (min_y.floor() - 1.0).max(0.0);
    let x1 = (max_x.ceil() + 2.0).min(f64::from(width));
    let y1 = (max_y.ceil() + 2.0).min(f64::from(height));
    if x0 >= x1 || y0 >= y1 {
        return Err(WindowError::OutsideRaster);
    }
    Ok((x0 as u32, y0 as u32, (x1 - x0) as u32, (y1 - y0) as u32))
}

/// Samples of one numeric band, kept in the source's type.
enum Samples {
    U8(Vec<u8>),
    I8(Vec<i8>),
    U16(Vec<u16>),
    I16(Vec<i16>),
    U32(Vec<u32>),
    I32(Vec<i32>),
    F32(Vec<f32>),
    F64(Vec<f64>),
}

impl Samples {
    fn like(chunk: &DecodingResult, count: usize) -> Result<Self, WindowError> {
        Ok(match chunk {
            DecodingResult::U8(_) => Self::U8(vec![0; count]),
            DecodingResult::I8(_) => Self::I8(vec![0; count]),
            DecodingResult::U16(_) => Self::U16(vec![0; count]),
            DecodingResult::I16(_) => Self::I16(vec![0; count]),
            DecodingResult::U32(_) => Self::U32(vec![0; count]),
            DecodingResult::I32(_) => Self::I32(vec![0; count]),
            DecodingResult::F32(_) => Self::F32(vec![0.0; count]),
            DecodingResult::F64(_) => Self::F64(vec![0.0; count]),
            _ => return Err(WindowError::UnsupportedSamples),
        })
    }

    /// Copy source sample `src` of `chunk` to output sample `dst`.
    fn copy(&mut self, chunk: &DecodingResult, src: usize, dst: usize) -> Result<(), WindowError> {
        match (self, chunk) {
            (Self::U8(out), DecodingResult::U8(c)) => out[dst] = c[src],
            (Self::I8(out), DecodingResult::I8(c)) => out[dst] = c[src],
            (Self::U16(out), DecodingResult::U16(c)) => out[dst] = c[src],
            (Self::I16(out), DecodingResult::I16(c)) => out[dst] = c[src],
            (Self::U32(out), DecodingResult::U32(c)) => out[dst] = c[src],
            (Self::I32(out), DecodingResult::I32(c)) => out[dst] = c[src],
            (Self::F32(out), DecodingResult::F32(c)) => out[dst] = c[src],
            (Self::F64(out), DecodingResult::F64(c)) => out[dst] = c[src],
            _ => return Err(WindowError::UnsupportedSamples),
        }
        Ok(())
    }
}

fn chunk_len(chunk: &DecodingResult) -> usize {
    match chunk {
        DecodingResult::U8(c) => c.len(),
        DecodingResult::I8(c) => c.len(),
        DecodingResult::U16(c) => c.len(),
        DecodingResult::I16(c) => c.len(),
        DecodingResult::U32(c) => c.len(),
        DecodingResult::I32(c) => c.len(),
        DecodingResult::F32(c) => c.len(),
        DecodingResult::F64(c) => c.len(),
        _ => 0,
    }
}

/// Copy the window of the first image of `reader` that covers `area` into a
/// new GeoTIFF, refusing a window of more than `max_samples` samples.
pub fn copy_geographic_window<R: Read + Seek>(
    reader: R,
    area: &GeographicBox,
    max_samples: u64,
) -> Result<Vec<u8>, WindowError> {
    area.validate()?;
    let mut dec = Decoder::new(reader)?.with_limits(Limits::unlimited());
    if !matches!(dec.colortype()?, tiff::ColorType::Gray(_)) {
        return Err(WindowError::UnsupportedSamples);
    }
    let (x, y, width, height) = pixel_window(&mut dec, area)?;
    if u64::from(width) * u64::from(height) > max_samples {
        return Err(WindowError::TooLarge {
            width,
            height,
            limit: max_samples,
        });
    }
    let scale = dec.get_tag_f64_vec(Tag::Unknown(TAG_MODEL_PIXEL_SCALE))?;
    let mut tiepoint = dec.get_tag_f64_vec(Tag::Unknown(TAG_MODEL_TIEPOINT))?;
    let directory = dec.get_tag_u16_vec(Tag::Unknown(TAG_GEO_KEY_DIRECTORY))?;
    let doubles = dec
        .get_tag_f64_vec(Tag::Unknown(TAG_GEO_DOUBLE_PARAMS))
        .ok();
    let ascii = dec
        .get_tag_ascii_string(Tag::Unknown(TAG_GEO_ASCII_PARAMS))
        .ok();
    let nodata = dec.get_tag_ascii_string(Tag::Unknown(GDAL_NODATA_TAG)).ok();
    // Output pixel (i, j) is source pixel (i + x, j + y): move the model point
    // of the tiepoint by the window offset (north-up, rows go south).
    tiepoint[3] += f64::from(x) * scale[0];
    tiepoint[4] -= f64::from(y) * scale[1];

    let (image_width, _) = dec.dimensions()?;
    let (chunk_width, chunk_height) = dec.chunk_dimensions();
    if chunk_width == 0 || chunk_height == 0 {
        return Err(WindowError::UnsupportedSamples);
    }
    let chunks_across = image_width.div_ceil(chunk_width);
    let count = width as usize * height as usize;
    let (end_x, end_y) = (x + width, y + height);
    let mut out: Option<Samples> = None;
    for cy in y / chunk_height..=(end_y - 1) / chunk_height {
        for cx in x / chunk_width..=(end_x - 1) / chunk_width {
            let index = cy * chunks_across + cx;
            let (cw, ch) = dec.chunk_data_dimensions(index);
            let chunk = dec.read_chunk(index)?;
            if chunk_len(&chunk) != cw as usize * ch as usize {
                return Err(WindowError::UnsupportedSamples);
            }
            let samples = match &mut out {
                Some(samples) => samples,
                None => out.insert(Samples::like(&chunk, count)?),
            };
            let (origin_x, origin_y) = (cx * chunk_width, cy * chunk_height);
            for sy in y.max(origin_y)..end_y.min(origin_y + ch) {
                for sx in x.max(origin_x)..end_x.min(origin_x + cw) {
                    let src = (sy - origin_y) as usize * cw as usize + (sx - origin_x) as usize;
                    let dst = (sy - y) as usize * width as usize + (sx - x) as usize;
                    samples.copy(&chunk, src, dst)?;
                }
            }
        }
    }
    let samples = out.ok_or(WindowError::OutsideRaster)?;

    let mut bytes = Cursor::new(Vec::new());
    {
        let mut encoder = TiffEncoder::new(&mut bytes)?;
        macro_rules! write {
            ($kind:ty, $data:expr) => {{
                let mut image = encoder.new_image::<$kind>(width, height)?;
                let dir = image.encoder();
                dir.write_tag(Tag::Unknown(TAG_MODEL_PIXEL_SCALE), &scale[..])?;
                dir.write_tag(Tag::Unknown(TAG_MODEL_TIEPOINT), &tiepoint[..])?;
                dir.write_tag(Tag::Unknown(TAG_GEO_KEY_DIRECTORY), &directory[..])?;
                if let Some(doubles) = &doubles {
                    dir.write_tag(Tag::Unknown(TAG_GEO_DOUBLE_PARAMS), &doubles[..])?;
                }
                if let Some(ascii) = &ascii {
                    dir.write_tag(Tag::Unknown(TAG_GEO_ASCII_PARAMS), ascii.as_str())?;
                }
                if let Some(nodata) = &nodata {
                    dir.write_tag(Tag::Unknown(GDAL_NODATA_TAG), nodata.as_str())?;
                }
                image.write_data($data)?;
            }};
        }
        match &samples {
            Samples::U8(data) => write!(colortype::Gray8, data),
            Samples::I8(data) => write!(colortype::GrayI8, data),
            Samples::U16(data) => write!(colortype::Gray16, data),
            Samples::I16(data) => write!(colortype::GrayI16, data),
            Samples::U32(data) => write!(colortype::Gray32, data),
            Samples::I32(data) => write!(colortype::GrayI32, data),
            Samples::F32(data) => write!(colortype::Gray32Float, data),
            Samples::F64(data) => write!(colortype::Gray64Float, data),
        }
    }
    Ok(bytes.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        KEY_GT_MODEL_TYPE, KEY_GT_RASTER_TYPE, KEY_PROJ_LINEAR_UNITS, KEY_PROJECTED_CS_TYPE,
        LINEAR_UNITS_METRE, MODEL_TYPE_PROJECTED, RASTER_TYPE_PIXEL_IS_AREA,
    };
    use geotiff_core::geokeys::{GeoKeyDirectory, GeoKeyValue};

    const SIZE: u32 = 64;

    /// A UTM 34N band shaped like Sentinel-2: area-registered 10 m pixels of
    /// `u16`, sample (0,0) centred on 45°N 21°E, in strips of eight rows, with
    /// each sample holding its own index.
    fn utm_band() -> Vec<u8> {
        let mut keys = GeoKeyDirectory::new();
        keys.set(KEY_GT_MODEL_TYPE, GeoKeyValue::Short(MODEL_TYPE_PROJECTED));
        keys.set(
            KEY_GT_RASTER_TYPE,
            GeoKeyValue::Short(RASTER_TYPE_PIXEL_IS_AREA),
        );
        keys.set(KEY_PROJECTED_CS_TYPE, GeoKeyValue::Short(32634));
        keys.set(
            KEY_PROJ_LINEAR_UNITS,
            GeoKeyValue::Short(LINEAR_UNITS_METRE),
        );
        let (directory, _, _) = keys.serialize().unwrap();
        // k0 · meridian arc to 45°N on WGS84, by Simpson quadrature of the
        // meridional radius of curvature.
        let datum = crate::Datum::wgs84();
        let e2 = datum.flattening() * (2.0 - datum.flattening());
        let m =
            |phi: f64| datum.semi_major_m * (1.0 - e2) / (1.0 - e2 * phi.sin().powi(2)).powf(1.5);
        let (steps, h) = (20_000, 45.0_f64.to_radians() / 20_000.0);
        let mut arc = m(0.0) + m(steps as f64 * h);
        for i in 1..steps {
            arc += m(i as f64 * h) * if i % 2 == 1 { 4.0 } else { 2.0 };
        }
        let northing = 0.9996 * arc * h / 3.0;
        let mut bytes = Cursor::new(Vec::new());
        {
            let mut encoder = TiffEncoder::new(&mut bytes).unwrap();
            let mut image = encoder.new_image::<colortype::Gray16>(SIZE, SIZE).unwrap();
            image.rows_per_strip(8).unwrap();
            let dir = image.encoder();
            dir.write_tag(Tag::Unknown(TAG_MODEL_PIXEL_SCALE), &[10.0, 10.0, 0.0][..])
                .unwrap();
            dir.write_tag(
                Tag::Unknown(TAG_MODEL_TIEPOINT),
                &[0.0, 0.0, 0.0, 499_995.0, northing + 5.0, 0.0][..],
            )
            .unwrap();
            dir.write_tag(Tag::Unknown(TAG_GEO_KEY_DIRECTORY), &directory[..])
                .unwrap();
            dir.write_tag(Tag::Unknown(GDAL_NODATA_TAG), "0").unwrap();
            let samples: Vec<u16> = (0..SIZE * SIZE).map(|i| i as u16).collect();
            image.write_data(&samples).unwrap();
        }
        bytes.into_inner()
    }

    /// Counts the bytes a decoder reads.
    struct Counting<R> {
        inner: R,
        read: std::rc::Rc<std::cell::Cell<usize>>,
    }

    impl<R: Read> Read for Counting<R> {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let n = self.inner.read(buf)?;
            self.read.set(self.read.get() + n);
            Ok(n)
        }
    }

    impl<R: Seek> Seek for Counting<R> {
        fn seek(&mut self, pos: std::io::SeekFrom) -> std::io::Result<u64> {
            self.inner.seek(pos)
        }
    }

    /// About 100–200 m east and 300–400 m south of 45°N 21°E.
    const FIELD: GeographicBox = GeographicBox {
        min_lat: 44.9964,
        min_lon: 21.00127,
        max_lat: 44.9973,
        max_lon: 21.00254,
    };

    #[test]
    fn copies_only_the_window_with_its_georeferencing_and_samples() {
        let source = utm_band();
        let read = std::rc::Rc::new(std::cell::Cell::new(0));
        let reader = Counting {
            inner: Cursor::new(source.clone()),
            read: read.clone(),
        };
        let window = copy_geographic_window(reader, &FIELD, 10_000).unwrap();
        assert!(
            read.get() < source.len() / 2,
            "read {} of {} bytes",
            read.get(),
            source.len()
        );

        let mut dec = Decoder::new(Cursor::new(window)).unwrap();
        let raster = read_source_raster(&mut dec).unwrap().unwrap();
        let (width, height) = dec.dimensions().unwrap();
        assert!(width < SIZE / 2 && height < SIZE / 2, "{width} x {height}");
        // 45°N 21°E is source sample (0,0), so the window's own coordinates
        // of that point are minus its offset.
        let [x, y] = raster.pixel_at(45.0, 21.0);
        let (x0, y0) = (-x.round(), -y.round());
        assert!((x + x0).abs() < 1e-3 && (y + y0).abs() < 1e-3, "{x} {y}");
        assert!(
            (8.0..=10.0).contains(&x0) && (28.0..=30.0).contains(&y0),
            "{x0} {y0}"
        );
        let samples = match dec.read_image().unwrap() {
            DecodingResult::U16(samples) => samples,
            other => panic!("samples keep their type: {other:?}"),
        };
        let at = |i: u32, j: u32| samples[(j * width + i) as usize];
        let source_index = |i: u32, j: u32| ((y0 as u32 + j) * SIZE + x0 as u32 + i) as u16;
        assert_eq!(at(0, 0), source_index(0, 0));
        assert_eq!(
            at(width - 1, height - 1),
            source_index(width - 1, height - 1)
        );
        assert_eq!(
            dec.get_tag_ascii_string(Tag::Unknown(GDAL_NODATA_TAG))
                .unwrap(),
            "0"
        );
    }

    #[test]
    fn a_box_off_the_raster_too_large_or_malformed_is_refused() {
        let far = GeographicBox {
            min_lat: 46.0,
            min_lon: 22.0,
            max_lat: 46.1,
            max_lon: 22.1,
        };
        assert!(matches!(
            copy_geographic_window(Cursor::new(utm_band()), &far, 10_000),
            Err(WindowError::OutsideRaster)
        ));
        assert!(matches!(
            copy_geographic_window(Cursor::new(utm_band()), &FIELD, 10),
            Err(WindowError::TooLarge { limit: 10, .. })
        ));
        let flipped = GeographicBox {
            min_lat: FIELD.max_lat,
            max_lat: FIELD.min_lat,
            ..FIELD
        };
        assert!(matches!(
            copy_geographic_window(Cursor::new(utm_band()), &flipped, 10_000),
            Err(WindowError::InvalidBox(_))
        ));
    }
}
