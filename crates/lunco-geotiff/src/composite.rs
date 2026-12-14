//! Several georeferenced bands merged onto one target grid.
//!
//! [`composite`] fills each cell of a WGS84 geographic grid from the first
//! source, in the caller's order, that has a valid value there. A value is
//! invalid outside the source, over its no-data, or where the source's class
//! band holds one of its masked classes. Tiles of one acquisition listed
//! together therefore join, and cells they leave unseen fall through to the
//! next acquisition. Which sources, in which order, and which classes mask is
//! the caller's policy.
//!
//! Cells are sampled at their own centres, computed from the grid's edges, so
//! a grid whose origin is not on a source pixel edge is not shifted.
//! [`write_geographic_band`] stores the result as an EPSG:4326 GeoTIFF with
//! the caller's report as standard `GDAL_METADATA` items.

use std::io::Cursor;

use geotiff_core::geokeys::{
    GEOGRAPHIC_TYPE, GT_MODEL_TYPE, GT_RASTER_TYPE, GeoKeyDirectory, GeoKeyValue,
};
use geotiff_core::tags::{
    TAG_GEO_ASCII_PARAMS, TAG_GEO_DOUBLE_PARAMS, TAG_GEO_KEY_DIRECTORY, TAG_MODEL_PIXEL_SCALE,
    TAG_MODEL_TIEPOINT,
};
use tiff::encoder::{TiffEncoder, colortype};
use tiff::tags::Tag;

use crate::{GeoRaster, SampleFilter};

/// GDAL's per-dataset metadata tag: `<GDALMetadata><Item name="…">…</Item>`.
pub const GDAL_METADATA_TAG: u16 = 42112;

/// A WGS84 geographic grid of `width` × `height` cells covering a
/// latitude/longitude box, cell `(0, 0)` at the north-west corner.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompositeGrid {
    /// Southern edge, degrees north.
    pub min_lat: f64,
    /// Western edge, degrees east.
    pub min_lon: f64,
    /// Northern edge, degrees north.
    pub max_lat: f64,
    /// Eastern edge, degrees east.
    pub max_lon: f64,
    /// Cells per row.
    pub width: u32,
    /// Rows.
    pub height: u32,
}

impl CompositeGrid {
    fn validate(&self, max_cells: u64) -> Result<(), CompositeError> {
        let finite = [self.min_lat, self.min_lon, self.max_lat, self.max_lon]
            .iter()
            .all(|value| value.is_finite());
        if !finite
            || self.min_lat >= self.max_lat
            || self.min_lon >= self.max_lon
            || self.min_lat < -90.0
            || self.max_lat > 90.0
            || self.width == 0
            || self.height == 0
        {
            return Err(CompositeError::Grid(
                "the grid needs min < max edges within ±90° latitude and at least one cell".into(),
            ));
        }
        let cells = u64::from(self.width) * u64::from(self.height);
        if cells > max_cells {
            return Err(CompositeError::Grid(format!(
                "the grid holds {cells} cells, more than the {max_cells} admitted"
            )));
        }
        Ok(())
    }

    fn cell_size(&self) -> [f64; 2] {
        [
            (self.max_lon - self.min_lon) / f64::from(self.width),
            (self.max_lat - self.min_lat) / f64::from(self.height),
        ]
    }

    /// Latitude/longitude of cell `(col, row)`'s centre.
    pub fn cell_centre(&self, col: u32, row: u32) -> [f64; 2] {
        let [dlon, dlat] = self.cell_size();
        [
            self.max_lat - (f64::from(row) + 0.5) * dlat,
            self.min_lon + (f64::from(col) + 0.5) * dlon,
        ]
    }
}

/// One source of a composite: a band, and optionally its class band with the
/// classes that mark a cell unseen.
#[derive(Debug, Clone, Copy)]
pub struct CompositeInput<'a> {
    /// The values.
    pub band: &'a GeoRaster,
    /// Classes sampled by nearest neighbour; no class value is unseen too.
    pub classes: Option<&'a GeoRaster>,
    /// Class values that mark a cell unseen (cloud, shadow, no data).
    pub mask_classes: &'a [u32],
}

/// A merged band with the number of cells each source filled.
#[derive(Debug, Clone, PartialEq)]
pub struct Composite {
    /// Row-major values; `NaN` where no source has a valid value.
    pub samples: Vec<f32>,
    /// Cells filled by each source, in input order.
    pub filled: Vec<u64>,
    /// Cells no source filled.
    pub missing: u64,
}

/// Why a composite could not be made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CompositeError {
    /// The target grid is invalid or too large.
    Grid(String),
    /// A source is not on the WGS84 ellipsoid the grid is in.
    Datum(usize),
    /// Encoding the result failed.
    Encode(String),
}

impl std::fmt::Display for CompositeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Grid(error) => write!(f, "{error}"),
            Self::Datum(index) => write!(
                f,
                "source {index} is not on the WGS84 ellipsoid the composite grid is in"
            ),
            Self::Encode(error) => write!(f, "writing the composite: {error}"),
        }
    }
}

impl std::error::Error for CompositeError {}

fn on_wgs84(raster: &GeoRaster) -> bool {
    let datum = raster.source().datum;
    let wgs84 = crate::Datum::wgs84();
    !datum.is_sphere()
        && (datum.semi_major_m - wgs84.semi_major_m).abs() < 1e-3
        && (datum.semi_minor_m - wgs84.semi_minor_m).abs() < 1e-3
}

/// Fill `grid` from `inputs` in order; see the module documentation.
pub fn composite(
    grid: &CompositeGrid,
    inputs: &[CompositeInput<'_>],
    filter: SampleFilter,
    max_cells: u64,
) -> Result<Composite, CompositeError> {
    grid.validate(max_cells)?;
    for (index, input) in inputs.iter().enumerate() {
        if !on_wgs84(input.band) || input.classes.is_some_and(|classes| !on_wgs84(classes)) {
            return Err(CompositeError::Datum(index));
        }
    }
    let cells = grid.width as usize * grid.height as usize;
    let mut samples = vec![f32::NAN; cells];
    let mut filled = vec![0u64; inputs.len()];
    let mut missing = 0u64;
    for row in 0..grid.height {
        for col in 0..grid.width {
            let [lat, lon] = grid.cell_centre(col, row);
            let found = inputs.iter().enumerate().find_map(|(index, input)| {
                if let Some(classes) = input.classes {
                    let class = classes.sample(lat, lon, SampleFilter::Nearest)?;
                    if input
                        .mask_classes
                        .iter()
                        .any(|masked| f64::from(*masked) == class)
                    {
                        return None;
                    }
                }
                input
                    .band
                    .sample(lat, lon, filter)
                    .map(|value| (index, value))
            });
            match found {
                Some((index, value)) => {
                    samples[row as usize * grid.width as usize + col as usize] = value as f32;
                    filled[index] += 1;
                }
                None => missing += 1,
            }
        }
    }
    Ok(Composite {
        samples,
        filled,
        missing,
    })
}

/// `<GDALMetadata><Item name="…">…</Item>…</GDALMetadata>`.
fn gdal_metadata_xml(metadata: &[(String, String)]) -> Result<String, CompositeError> {
    use quick_xml::events::{BytesEnd, BytesStart, BytesText, Event};
    let encode = |error: std::io::Error| CompositeError::Encode(error.to_string());
    let mut writer = quick_xml::Writer::new(Vec::new());
    writer
        .write_event(Event::Start(BytesStart::new("GDALMetadata")))
        .map_err(encode)?;
    for (name, value) in metadata {
        let mut item = BytesStart::new("Item");
        item.push_attribute(("name", name.as_str()));
        writer.write_event(Event::Start(item)).map_err(encode)?;
        writer
            .write_event(Event::Text(BytesText::new(value)))
            .map_err(encode)?;
        writer
            .write_event(Event::End(BytesEnd::new("Item")))
            .map_err(encode)?;
    }
    writer
        .write_event(Event::End(BytesEnd::new("GDALMetadata")))
        .map_err(encode)?;
    String::from_utf8(writer.into_inner())
        .map_err(|error| CompositeError::Encode(error.to_string()))
}

/// Encode a grid's samples as a single-band Float32 EPSG:4326 GeoTIFF with
/// `metadata` as `GDAL_METADATA` items. `NaN` marks cells without a value.
pub fn write_geographic_band(
    grid: &CompositeGrid,
    samples: &[f32],
    metadata: &[(String, String)],
) -> Result<Vec<u8>, CompositeError> {
    let encode = |error: &dyn std::fmt::Display| CompositeError::Encode(error.to_string());
    if samples.len() != grid.width as usize * grid.height as usize {
        return Err(CompositeError::Encode(
            "the samples do not fill the grid".into(),
        ));
    }
    let mut keys = GeoKeyDirectory::new();
    keys.set(GT_MODEL_TYPE, GeoKeyValue::Short(2));
    keys.set(GT_RASTER_TYPE, GeoKeyValue::Short(1));
    keys.set(GEOGRAPHIC_TYPE, GeoKeyValue::Short(4326));
    let (directory, doubles, ascii) = keys.serialize().map_err(|error| encode(&error))?;
    let [dlon, dlat] = grid.cell_size();
    let xml = gdal_metadata_xml(metadata)?;
    let mut bytes = Vec::new();
    {
        let mut encoder = TiffEncoder::new(Cursor::new(&mut bytes)).map_err(|e| encode(&e))?;
        let mut image = encoder
            .new_image::<colortype::Gray32Float>(grid.width, grid.height)
            .map_err(|e| encode(&e))?;
        let dir = image.encoder();
        dir.write_tag(Tag::Unknown(TAG_MODEL_PIXEL_SCALE), &[dlon, dlat, 0.0][..])
            .map_err(|e| encode(&e))?;
        dir.write_tag(
            Tag::Unknown(TAG_MODEL_TIEPOINT),
            &[0.0, 0.0, 0.0, grid.min_lon, grid.max_lat, 0.0][..],
        )
        .map_err(|e| encode(&e))?;
        if !doubles.is_empty() {
            dir.write_tag(Tag::Unknown(TAG_GEO_DOUBLE_PARAMS), &doubles[..])
                .map_err(|e| encode(&e))?;
        }
        if !ascii.is_empty() {
            dir.write_tag(Tag::Unknown(TAG_GEO_ASCII_PARAMS), ascii.as_str())
                .map_err(|e| encode(&e))?;
        }
        dir.write_tag(Tag::Unknown(TAG_GEO_KEY_DIRECTORY), &directory[..])
            .map_err(|e| encode(&e))?;
        dir.write_tag(Tag::Unknown(GDAL_METADATA_TAG), xml.as_str())
            .map_err(|e| encode(&e))?;
        image.write_data(samples).map_err(|e| encode(&e))?;
    }
    Ok(bytes)
}

/// The `GDAL_METADATA` items of a TIFF, in order; empty when it has none or
/// it is not well-formed. Only dataset-level items (a `name` attribute alone)
/// are read; band- or role-qualified items describe something else.
pub fn read_gdal_metadata<R: std::io::Read + std::io::Seek>(
    decoder: &mut tiff::decoder::Decoder<R>,
) -> Vec<(String, String)> {
    let Ok(xml) = decoder.get_tag_ascii_string(Tag::Unknown(GDAL_METADATA_TAG)) else {
        return Vec::new();
    };
    parse_gdal_metadata(&xml).unwrap_or_default()
}

fn parse_gdal_metadata(xml: &str) -> Option<Vec<(String, String)>> {
    use quick_xml::events::Event;
    let mut reader = quick_xml::Reader::from_str(xml);
    let mut items = Vec::new();
    // The name of the dataset-level item being read, and its text so far.
    let mut current: Option<(String, String)> = None;
    loop {
        match reader.read_event().ok()? {
            Event::Start(start) if start.name().as_ref() == b"Item" => {
                let mut name = None;
                let mut qualified = false;
                for attribute in start.attributes() {
                    let attribute = attribute.ok()?;
                    let value = attribute
                        .decode_and_unescape_value(reader.decoder())
                        .ok()?
                        .into_owned();
                    if attribute.key.as_ref() == b"name" {
                        name = Some(value);
                    } else {
                        qualified = true;
                    }
                }
                current = name
                    .filter(|_| !qualified)
                    .map(|name| (name, String::new()));
            }
            Event::Text(text) => {
                if let Some((_, value)) = current.as_mut() {
                    value.push_str(&text.decode().ok()?);
                }
            }
            Event::GeneralRef(reference) => {
                if let Some((_, value)) = current.as_mut() {
                    let name = reference.decode().ok()?;
                    let resolved = quick_xml::escape::resolve_xml_entity(&name)?;
                    value.push_str(resolved);
                }
            }
            Event::End(end) if end.name().as_ref() == b"Item" => {
                items.extend(current.take());
            }
            Event::Eof => return Some(items),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A WGS84 geographic band of 0.1° cells, `width` × `height`, upper-left at
    /// (`north`, `west`), every cell `value` (or `class(col, row)`).
    fn band(
        north: f64,
        west: f64,
        width: u32,
        height: u32,
        value: impl Fn(u32, u32) -> f32,
    ) -> GeoRaster {
        let grid = CompositeGrid {
            min_lat: north - 0.1 * f64::from(height),
            min_lon: west,
            max_lat: north,
            max_lon: west + 0.1 * f64::from(width),
            width,
            height,
        };
        let samples: Vec<f32> = (0..height)
            .flat_map(|row| (0..width).map(move |col| (col, row)))
            .map(|(col, row)| value(col, row))
            .collect();
        let bytes = write_geographic_band(&grid, &samples, &[]).unwrap();
        GeoRaster::decode(&bytes, 1 << 20).unwrap()
    }

    #[test]
    fn tiles_join_and_unseen_cells_fall_through_to_the_next_source() {
        // Two same-day tiles: west half and east half of 1° × 1°.
        let west = band(46.0, 20.0, 5, 10, |_, _| 1.0);
        let east = band(46.0, 20.5, 5, 10, |_, _| 2.0);
        // The east tile's class band marks its northern half as cloud (9).
        let east_classes = band(46.0, 20.5, 5, 10, |_, row| if row < 5 { 9.0 } else { 4.0 });
        // An earlier, complete acquisition.
        let earlier = band(46.0, 20.0, 10, 10, |_, _| 3.0);
        let grid = CompositeGrid {
            min_lat: 45.0,
            min_lon: 20.0,
            max_lat: 46.0,
            max_lon: 21.2,
            width: 12,
            height: 10,
        };
        let inputs = [
            CompositeInput {
                band: &west,
                classes: None,
                mask_classes: &[],
            },
            CompositeInput {
                band: &east,
                classes: Some(&east_classes),
                mask_classes: &[8, 9, 10],
            },
            CompositeInput {
                band: &earlier,
                classes: None,
                mask_classes: &[],
            },
        ];
        let result = composite(&grid, &inputs, SampleFilter::Nearest, 1 << 20).unwrap();
        let at = |col: usize, row: usize| result.samples[row * 12 + col];
        assert_eq!(at(0, 0), 1.0);
        assert_eq!(at(7, 8), 2.0);
        // Cloud on the east tile falls through to the earlier acquisition.
        assert_eq!(at(7, 1), 3.0);
        // Beyond every source (east of 21.0°).
        assert!(at(11, 4).is_nan());
        assert_eq!(result.filled, vec![50, 25, 25]);
        assert_eq!(result.missing, 20);
    }

    #[test]
    fn an_origin_off_the_source_pixel_edges_does_not_shift_the_image() {
        // Columns of 0.1° alternate 0, 1, 2, ...
        let source = band(46.0, 20.0, 10, 1, |col, _| col as f32);
        // A grid of 0.05° cells starting 0.025° inside the source's west edge.
        let grid = CompositeGrid {
            min_lat: 45.95,
            min_lon: 20.025,
            max_lat: 46.0,
            max_lon: 20.525,
            width: 10,
            height: 1,
        };
        let input = [CompositeInput {
            band: &source,
            classes: None,
            mask_classes: &[],
        }];
        let result = composite(&grid, &input, SampleFilter::Nearest, 1 << 20).unwrap();
        // Cell centres at 20.05, 20.10, 20.15, ...: each takes the source
        // pixel it lies in (a shifted image would take the next one).
        let expected: Vec<f32> = [0, 1, 1, 2, 2, 3, 3, 4, 4, 5]
            .iter()
            .map(|v| *v as f32)
            .collect();
        // 20.10 is a pixel edge; nearest takes the pixel whose centre is
        // closer, and the centres 20.05 and 20.15 are equidistant, so check
        // only the cells strictly inside a pixel.
        for col in [0, 2, 4, 6, 8] {
            assert_eq!(result.samples[col], expected[col], "cell {col}");
        }
        // Round trip: the written grid reads back on the same lattice.
        let bytes = write_geographic_band(
            &grid,
            &result.samples,
            &[("source_0_label".into(), "2025-05-12 & <tile>".into())],
        )
        .unwrap();
        let back = GeoRaster::decode(&bytes, 1 << 20).unwrap();
        assert_eq!(back.sample(45.975, 20.15, SampleFilter::Nearest), Some(1.0));
        assert_eq!(
            back.metadata(),
            &[(
                "source_0_label".to_owned(),
                "2025-05-12 & <tile>".to_owned()
            )]
        );
    }

    #[test]
    fn only_dataset_level_metadata_items_are_read() {
        let xml = r#"<GDALMetadata><Item name="scale" sample="0" role="scale">0.0001</Item><Item name="credit">ESA &amp; EU</Item></GDALMetadata>"#;
        assert_eq!(
            parse_gdal_metadata(xml),
            Some(vec![("credit".to_owned(), "ESA & EU".to_owned())])
        );
        assert_eq!(
            parse_gdal_metadata("<GDALMetadata><Item name=\"a\">x</Wrong>"),
            None
        );
    }

    #[test]
    fn a_bad_or_oversized_grid_is_refused() {
        let source = band(46.0, 20.0, 2, 2, |_, _| 1.0);
        let input = [CompositeInput {
            band: &source,
            classes: None,
            mask_classes: &[],
        }];
        let mut grid = CompositeGrid {
            min_lat: 45.0,
            min_lon: 20.0,
            max_lat: 46.0,
            max_lon: 21.0,
            width: 10,
            height: 10,
        };
        assert!(matches!(
            composite(&grid, &input, SampleFilter::Nearest, 99),
            Err(CompositeError::Grid(_))
        ));
        grid.max_lat = 44.0;
        assert!(matches!(
            composite(&grid, &input, SampleFilter::Nearest, 1 << 20),
            Err(CompositeError::Grid(_))
        ));
    }
}
