//! Generate the repository-owned Earth imagery fixture:
//! `assets/scenes/tests/terrain_imagery/fixtures/earth_imagery_field/`.
//!
//! * `materials/textures/heightmap.tif` — a 1280 m WGS84 DEM crop centred on
//!   45.25 N 20.40 E, written in the processed-DEM layout (crop-centred
//!   equirectangular on the Earth simulation sphere, frame `WGS84`).
//! * `imagery/S2_<date>_<band>.tif` — Sentinel-2 L2A-shaped bands (B04, B08,
//!   SCL) in UTM zone 34N (EPSG:32634), 10 m area pixels, uint16 digital
//!   numbers with the L2A `BOA_ADD_OFFSET` of -1000 (reflectance =
//!   DN / 10000 - 0.1).
//!
//! Two acquisitions describe the same four parcels: spring (cloud over the
//! south-east parcel, SCL class 9) and late summer (wheat harvested,
//! maize at full canopy, no cloud). `S2_OFFSITE_B04.tif` lies 30 km east of
//! the site, for the no-overlap case. `S2_20250512_{W,E}_<band>.tif` split the
//! spring pass into two same-day tiles: each holds its half of the field
//! (west of the centre, or from the centre east) and declares DN 0, the L2A
//! no-data value, over the other half. Values are synthetic and deterministic.
//!
//! ```text
//! cargo run -p lunco-geotiff --example generate_earth_imagery_fixture -- \
//!     assets/scenes/tests/terrain_imagery/fixtures/earth_imagery_field
//! ```

use std::path::Path;

use geotiff_core::geokeys::{
    GT_MODEL_TYPE, GT_RASTER_TYPE, GeoKeyDirectory, GeoKeyValue, PROJ_LINEAR_UNITS,
    PROJECTED_CS_TYPE,
};
use geotiff_core::tags::{
    TAG_GEO_ASCII_PARAMS, TAG_GEO_DOUBLE_PARAMS, TAG_GEO_KEY_DIRECTORY, TAG_MODEL_PIXEL_SCALE,
    TAG_MODEL_TIEPOINT,
};
use lunco_geotiff::{
    Datum, GeoFrame, GeoTransform, RasterProjection, SourceRaster, write_geo_tags,
};
use tiff::encoder::{TiffEncoder, colortype};
use tiff::tags::Tag;

const CENTER_LAT: f64 = 45.25;
const CENTER_LON: f64 = 20.40;
const DEM_SPAN_M: f64 = 1280.0;
const DEM_NODES: usize = 129;
const BAND_PIXEL_M: f64 = 10.0;
const BAND_PIXELS: u32 = 180;

/// (red, nir) surface reflectance per parcel: NW, NE, SW, SE.
type Parcels = [[f64; 2]; 4];
const SPRING: Parcels = [[0.04, 0.42], [0.15, 0.22], [0.08, 0.26], [0.05, 0.36]];
const SUMMER: Parcels = [[0.16, 0.24], [0.15, 0.22], [0.03, 0.46], [0.07, 0.30]];

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let root = std::env::args()
        .nth(1)
        .ok_or("usage: generate_earth_imagery_fixture <fixture directory>")?;
    let root = Path::new(&root);
    std::fs::create_dir_all(root.join("materials/textures"))?;
    std::fs::create_dir_all(root.join("imagery"))?;
    write_dem(&root.join("materials/textures/heightmap.tif"))?;

    // UTM 34N coordinates of the site centre, snapped to the 10 m lattice.
    let utm = SourceRaster {
        datum: Datum::wgs84(),
        pixel_size: [1.0, 1.0],
        origin: [0.0, 0.0],
        false_origin: [500_000.0, 0.0],
        projection: RasterProjection::TransverseMercator {
            latitude_deg: 0.0,
            longitude_deg: 21.0,
            scale: 0.9996,
        },
    };
    let [easting, south] = utm.pixel_at(CENTER_LAT, CENTER_LON);
    let center = [
        (easting / BAND_PIXEL_M).round() * BAND_PIXEL_M,
        (-south / BAND_PIXEL_M).round() * BAND_PIXEL_M,
    ];
    for (date, parcels, cloud) in [("20250512", SPRING, true), ("20250803", SUMMER, false)] {
        let field = Field { parcels, cloud };
        for band in ["B04", "B08", "SCL"] {
            write_band(
                &root.join(format!("imagery/S2_{date}_{band}.tif")),
                center,
                None,
                |east, north| field.sample(band, east, north),
            )?;
        }
    }
    let spring = Field {
        parcels: SPRING,
        cloud: true,
    };
    for (tile, west) in [("W", true), ("E", false)] {
        for band in ["B04", "B08", "SCL"] {
            write_band(
                &root.join(format!("imagery/S2_20250512_{tile}_{band}.tif")),
                center,
                Some(0),
                |east, north| {
                    if (east < 0.0) == west {
                        spring.sample(band, east, north)
                    } else {
                        0
                    }
                },
            )?;
        }
    }
    let offsite = [center[0] + 30_000.0, center[1]];
    write_band(
        &root.join("imagery/S2_OFFSITE_B04.tif"),
        offsite,
        None,
        |_, _| reflectance_dn(0.1),
    )?;
    Ok(())
}

struct Field {
    parcels: Parcels,
    cloud: bool,
}

impl Field {
    /// Value of `band` at metres (east, north) from the site centre.
    fn sample(&self, band: &str, east: f64, north: f64) -> u16 {
        let parcel = match (east >= 0.0, north >= 0.0) {
            (false, true) => 0,
            (true, true) => 1,
            (false, false) => 2,
            (true, false) => 3,
        };
        let clouded = self.cloud && (east - 300.0).hypot(north + 300.0) < 200.0;
        let [red, nir] = self.parcels[parcel];
        match band {
            "B04" if clouded => reflectance_dn(0.45),
            "B08" if clouded => reflectance_dn(0.48),
            "B04" => reflectance_dn(red),
            "B08" => reflectance_dn(nir),
            _ if clouded => 9,
            _ if nir - red > 0.15 => 4,
            _ => 5,
        }
    }
}

/// L2A digital number for a surface reflectance (`BOA_ADD_OFFSET` = -1000).
fn reflectance_dn(reflectance: f64) -> u16 {
    ((reflectance + 0.1) * 10_000.0).round() as u16
}

fn write_dem(path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    let transform = GeoTransform::centred_square(
        DEM_SPAN_M,
        DEM_NODES,
        GeoFrame::Wgs84.body_radius_m(),
        CENTER_LAT,
        CENTER_LON,
    )
    .with_frame(GeoFrame::Wgs84);
    let spacing = transform.pixel_size_m;
    let mut heights = Vec::with_capacity(DEM_NODES * DEM_NODES);
    for row in 0..DEM_NODES {
        for col in 0..DEM_NODES {
            let east = transform.origin_x_m + col as f64 * spacing;
            let north = transform.origin_y_m - row as f64 * spacing;
            // A loess plain: 78 m datum, a 2 m swell, and a 1.5 m drainage dip.
            let swell = 2.0 * (east / 400.0).sin() * (north / 520.0).cos();
            let dip = -1.5 * (-(east + 200.0).powi(2) / 60_000.0).exp();
            heights.push((78.0 + swell + dip) as f32);
        }
    }
    let mut file = std::fs::File::create(path)?;
    let mut encoder = TiffEncoder::new(&mut file)?;
    let mut image =
        encoder.new_image::<colortype::Gray32Float>(DEM_NODES as u32, DEM_NODES as u32)?;
    write_geo_tags(image.encoder(), &transform, GeoFrame::Wgs84.body_citation())?;
    image.write_data(&heights)?;
    Ok(())
}

fn write_band(
    path: &Path,
    center: [f64; 2],
    nodata: Option<u16>,
    value: impl Fn(f64, f64) -> u16,
) -> Result<(), Box<dyn std::error::Error>> {
    let half = f64::from(BAND_PIXELS) * BAND_PIXEL_M / 2.0;
    let mut samples = Vec::with_capacity((BAND_PIXELS * BAND_PIXELS) as usize);
    for row in 0..BAND_PIXELS {
        for col in 0..BAND_PIXELS {
            let east = -half + (f64::from(col) + 0.5) * BAND_PIXEL_M;
            let north = half - (f64::from(row) + 0.5) * BAND_PIXEL_M;
            samples.push(value(east, north));
        }
    }
    let mut keys = GeoKeyDirectory::new();
    keys.set(GT_MODEL_TYPE, GeoKeyValue::Short(1));
    // PixelIsArea: the tiepoint is the upper-left corner of pixel (0, 0).
    keys.set(GT_RASTER_TYPE, GeoKeyValue::Short(1));
    keys.set(PROJECTED_CS_TYPE, GeoKeyValue::Short(32634));
    keys.set(PROJ_LINEAR_UNITS, GeoKeyValue::Short(9001));
    let (directory, doubles, ascii) = keys.serialize()?;
    let mut file = std::fs::File::create(path)?;
    let mut encoder = TiffEncoder::new(&mut file)?;
    let mut image = encoder.new_image::<colortype::Gray16>(BAND_PIXELS, BAND_PIXELS)?;
    let dir = image.encoder();
    dir.write_tag(
        Tag::Unknown(TAG_MODEL_PIXEL_SCALE),
        &[BAND_PIXEL_M, BAND_PIXEL_M, 0.0][..],
    )?;
    dir.write_tag(
        Tag::Unknown(TAG_MODEL_TIEPOINT),
        &[0.0, 0.0, 0.0, center[0] - half, center[1] + half, 0.0][..],
    )?;
    if !doubles.is_empty() {
        dir.write_tag(Tag::Unknown(TAG_GEO_DOUBLE_PARAMS), &doubles[..])?;
    }
    if !ascii.is_empty() {
        dir.write_tag(Tag::Unknown(TAG_GEO_ASCII_PARAMS), ascii.as_str())?;
    }
    dir.write_tag(Tag::Unknown(TAG_GEO_KEY_DIRECTORY), &directory[..])?;
    if let Some(nodata) = nodata {
        dir.write_tag(
            Tag::Unknown(lunco_geotiff::GDAL_NODATA_TAG),
            nodata.to_string().as_str(),
        )?;
    }
    image.write_data(&samples)?;
    Ok(())
}
