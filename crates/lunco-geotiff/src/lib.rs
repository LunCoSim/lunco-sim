//! The **geo** half of a GeoTIFF.
//!
//! We have shipped TIFFs for a long time and called them GeoTIFFs. They were not:
//! the encoder wrote pixels only, and the decoder's own doc said *"Geo tags are
//! ignored — only the raster matters; spacing/extent come from `DemMetadata`."* So
//! every raster left the pipeline stripped of where it is, and a sidecar
//! `metadata.yaml` carried that fact alongside it — a second source of truth that
//! could, and did, drift.
//!
//! This crate is the missing half, in one place, shared by the writer
//! (`lunco-assets`) and the reader (`lunco-terrain-bake`). See
//! `docs/architecture/57-dem-georeferencing.md`.
//!
//! ## What we write, and why it is the honest description
//!
//! A spherical projection centred on the crop, with coordinates in metres.
//! Equirectangular crops are locally metric at their centre; orthographic crops
//! use the site's tangent-plane coordinates throughout the projected hemisphere.
//!
//! ## The body frame is declared, never assumed
//!
//! LRO/LOLA/NAC products are MOON_ME; MOON_PA differs by ≈ 875 m on the
//! surface; Earth products are WGS84. A [`GeoFrame`] declared on the transform
//! is written as the bare token in the `GTCitation` GeoKey and parsed back on
//! read; a raster that declares nothing reads back `None` — unknown, not a
//! default guess.
//!
//! ## Pixel-is-point, not pixel-is-area
//!
//! Our sampling is **node-based**: sample 0 sits exactly on `-half_extent` and
//! sample `res-1` exactly on `+half_extent`, spread corner to corner
//! (`HeightGrid`, `cell = 2*half_extent / (res - 1)`). That is
//! `RasterPixelIsPoint`. Declaring the GDAL-default `RasterPixelIsArea` would
//! offset every sample by half a pixel — 0.98 m on the Apollo 15 crop, which is
//! half a rover width and precisely the scale at which a slope baseline argument
//! is settled.

use std::io::{Read, Seek, Write};

use geotiff_core::geokeys::{GeoKeyDirectory, GeoKeyValue};
use geotiff_core::tags::{
    TAG_GEO_ASCII_PARAMS, TAG_GEO_DOUBLE_PARAMS, TAG_GEO_KEY_DIRECTORY, TAG_MODEL_PIXEL_SCALE,
    TAG_MODEL_TIEPOINT,
};
use tiff::encoder::{DirectoryEncoder, TiffKind};
use tiff::tags::Tag;

mod composite;
mod crop;
mod projection;
mod raster;
mod window;
pub use composite::{
    Composite, CompositeError, CompositeGrid, CompositeInput, GDAL_METADATA_TAG, composite,
    read_gdal_metadata, write_geographic_band,
};
pub use crop::{CropError, CropLattice, SampleFilter};
pub use projection::{
    Datum, RasterProjection, SourceRaster, equirectangular_geographic_offset,
    orthographic_geographic_offset, read_source_raster,
};
pub use raster::{GeoRaster, MAX_HELD_SAMPLES, RasterError};
pub use window::{GeographicBox, WindowError, copy_geographic_window};

// GeoKey ids (OGC 01-004, Annex F). `geotiff-core` names the ones it models; the
// projection-parameter keys below are not in its constant set, so they are spelled
// out here against the spec.
use geotiff_core::geokeys::{
    GEOG_ANGULAR_UNITS as KEY_GEOG_ANGULAR_UNITS, GEOG_CITATION as KEY_GEOG_CITATION,
    GEOGRAPHIC_TYPE as KEY_GEOG_TYPE, GT_CITATION as KEY_GT_CITATION,
    GT_MODEL_TYPE as KEY_GT_MODEL_TYPE, GT_RASTER_TYPE as KEY_GT_RASTER_TYPE,
    PROJ_COORD_TRANS as KEY_PROJ_COORD_TRANS, PROJ_LINEAR_UNITS as KEY_PROJ_LINEAR_UNITS,
    PROJECTED_CS_TYPE as KEY_PROJECTED_CS_TYPE, PROJECTION as KEY_PROJECTION,
};
const KEY_GEOG_SEMI_MAJOR: u16 = 2057;
const KEY_GEOG_SEMI_MINOR: u16 = 2058;
const KEY_PROJ_STD_PARALLEL1: u16 = 3078;
const KEY_PROJ_CENTER_LONG: u16 = 3088;
const KEY_PROJ_CENTER_LAT: u16 = 3089;
const KEY_PROJ_NAT_ORIGIN_LAT: u16 = 3081;

const MODEL_TYPE_PROJECTED: u16 = 1;
/// Sample positions ARE the grid nodes — see the module note.
const RASTER_TYPE_PIXEL_IS_POINT: u16 = 2;
/// Each sample covers a cell anchored at its outer corner — the GDAL default,
/// and the spec's default when the key is absent.
const RASTER_TYPE_PIXEL_IS_AREA: u16 = 1;
const USER_DEFINED: u16 = 32767;
const LINEAR_UNITS_METRE: u16 = 9001;
const ANGULAR_UNITS_DEGREE: u16 = 9102;
/// `CT_Equirectangular`.
const COORD_TRANS_EQUIRECTANGULAR: u16 = 17;
/// `CT_Orthographic`, a body-centred tangent-plane projection.
const COORD_TRANS_ORTHOGRAPHIC: u16 = 21;

/// Projection used to describe a crop's local metric coordinates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalProjection {
    /// Equirectangular, with a standard parallel at the crop centre.
    Equirectangular,
    /// Orthographic projection onto the crop centre's tangent plane.
    Orthographic,
}

/// Which body-fixed reference frame a raster's coordinates are in.
///
/// LRO/LOLA/NAC-derived products are MOON_ME (mean-Earth/polar-axis); the
/// principal-axis frame MOON_PA differs by ≈ 875 m on the surface — larger than
/// a whole crop's placement tolerance, so the file must say which one it means
/// rather than leave a consumer to assume. Earth products (Copernicus DEM,
/// Sentinel-2) are WGS84 geodetic coordinates.
///
/// A frame names its body. That is how an ellipsoid-referenced source learns
/// the simulation sphere its output crop is written on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeoFrame {
    /// Mean Earth / polar axis — the frame of LRO/LOLA/NAC products.
    MoonMe,
    /// Principal axis — the frame ephemerides (DE-series) work in.
    MoonPa,
    /// WGS84 geodetic latitude and longitude on Earth.
    Wgs84,
}

impl GeoFrame {
    /// Every accepted token, for diagnostics that list the valid choices.
    pub const TOKENS: [&'static str; 3] = ["MOON_ME", "MOON_PA", "WGS84"];

    /// The token written to (and parsed from) the `GTCitation` GeoKey.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::MoonMe => "MOON_ME",
            Self::MoonPa => "MOON_PA",
            Self::Wgs84 => "WGS84",
        }
    }

    /// Exact-token parse. Anything else is `None`: an undeclared frame stays
    /// *unknown* — a guessed frame is indistinguishable from a correct one
    /// until something is 875 m off.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "MOON_ME" => Some(Self::MoonMe),
            "MOON_PA" => Some(Self::MoonPa),
            "WGS84" => Some(Self::Wgs84),
            _ => None,
        }
    }

    /// NAIF id of the body this frame is fixed to.
    pub fn body_naif(self) -> i32 {
        match self {
            Self::MoonMe | Self::MoonPa => 301,
            Self::Wgs84 => 399,
        }
    }

    /// Mean radius of the simulation sphere for this frame's body, metres.
    pub fn body_radius_m(self) -> f64 {
        match self {
            Self::MoonMe | Self::MoonPa => lunco_celestial_data::MOON_MEAN_RADIUS_M,
            Self::Wgs84 => lunco_celestial_data::EARTH_MEAN_RADIUS_M,
        }
    }

    /// Human-readable geographic citation written beside the frame token.
    pub fn body_citation(self) -> &'static str {
        match self {
            Self::MoonMe | Self::MoonPa => "Moon 2000",
            Self::Wgs84 => "Earth mean sphere (WGS84 geodetic coordinates)",
        }
    }
}

/// Where a raster sits, in the scene's own metric frame.
///
/// This describes the crop's metric grid and supported spherical projection.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GeoTransform {
    /// Ground metres per pixel, both axes (square pixels only — a non-square DEM
    /// is rejected upstream).
    pub pixel_size_m: f64,
    /// Model X of the upper-left sample (west edge, since +X is east).
    pub origin_x_m: f64,
    /// Model Y of the upper-left sample (north edge; +Y is north, so this is
    /// positive and Y decreases with row — the sign flip that makes row 0 north).
    pub origin_y_m: f64,
    /// Body radius the frame is on, metres. Carried so a consumer can tell a
    /// lunar raster from a terrestrial one.
    pub body_radius_m: f64,
    /// Geodetic latitude of the crop centre, degrees. The selected projection
    /// carries that point together with the metric local grid.
    pub center_lat_deg: f64,
    /// Geodetic longitude of the crop centre, degrees — the projection's natural
    /// origin longitude (central meridian).
    pub center_lon_deg: f64,
    /// Projection mapping body coordinates onto this local grid.
    pub projection: Option<LocalProjection>,
    /// Body-fixed frame the lat/lon above are in. `None` means the file
    /// does not say — unknown, never a default guess.
    pub frame: Option<GeoFrame>,
}

impl GeoTransform {
    /// The transform for a square crop of `size_m` across `res` samples, centred
    /// on the given geodetic point — the layout the DEM processor produces.
    pub fn centred_square(
        size_m: f64,
        res: usize,
        body_radius_m: f64,
        center_lat_deg: f64,
        center_lon_deg: f64,
    ) -> Self {
        let half = size_m * 0.5;
        // Node-based spacing: res-1 intervals span the full extent, matching
        // `HeightGrid`. Using `res` here would shrink the grid by one pixel.
        let pixel_size_m = if res > 1 {
            size_m / (res as f64 - 1.0)
        } else {
            size_m
        };
        Self {
            pixel_size_m,
            origin_x_m: -half,
            origin_y_m: half,
            body_radius_m,
            center_lat_deg,
            center_lon_deg,
            projection: Some(LocalProjection::Equirectangular),
            frame: None,
        }
    }

    /// Declare the body frame the coordinates are in — `MoonMe` for anything
    /// LROC/LOLA-derived, `Wgs84` for Earth products. Only the source's
    /// provenance can know this, so it is declared explicitly rather than
    /// defaulted by the constructor.
    pub fn with_frame(mut self, frame: GeoFrame) -> Self {
        self.frame = Some(frame);
        self
    }

    /// Select the standard projection recorded in the output GeoTIFF.
    pub fn with_projection(mut self, projection: LocalProjection) -> Self {
        self.projection = Some(projection);
        self
    }

    /// Full ground span, metres — `(res - 1) * pixel_size`, node-based.
    pub fn extent_m(&self, res: usize) -> f64 {
        if res > 1 {
            self.pixel_size_m * (res as f64 - 1.0)
        } else {
            self.pixel_size_m
        }
    }
}

/// Write the georeferencing tags into an open TIFF directory.
///
/// Call before finishing the image. The `citation` names the body for a human
/// reading the file in QGIS or `gdalinfo` — it carries no semantics.
pub fn write_geo_tags<W, K>(
    dir: &mut DirectoryEncoder<'_, W, K>,
    tf: &GeoTransform,
    citation: &str,
) -> tiff::TiffResult<()>
where
    W: Write + Seek,
    K: TiffKind,
{
    dir.write_tag(
        Tag::Unknown(TAG_MODEL_PIXEL_SCALE),
        &[tf.pixel_size_m, tf.pixel_size_m, 0.0][..],
    )?;
    // Raster (0,0) maps to the model's upper-left corner.
    dir.write_tag(
        Tag::Unknown(TAG_MODEL_TIEPOINT),
        &[0.0, 0.0, 0.0, tf.origin_x_m, tf.origin_y_m, 0.0][..],
    )?;

    // A user-defined spherical projection with its origin at the crop centre.
    // Orthographic coordinates are the body's tangent-plane coordinates;
    // equirectangular coordinates are locally metric near the origin.
    //
    // `geotiff-core` owns the encoding: key ordering, the value-offset indices into
    // the doubles array, and the ASCII terminators. Hand-rolling that is how you
    // produce a file that opens fine and georeferences wrongly.
    let mut keys = GeoKeyDirectory::new();
    keys.set(KEY_GT_MODEL_TYPE, GeoKeyValue::Short(MODEL_TYPE_PROJECTED));
    keys.set(
        KEY_GT_RASTER_TYPE,
        GeoKeyValue::Short(RASTER_TYPE_PIXEL_IS_POINT),
    );
    // The body frame rides in GTCitation as the bare token ("MOON_ME",
    // "WGS84") — there is no numeric GeoKey for planetary frames, and the
    // citation is the key planetary tooling (USGS/ISIS, GDAL) reads frame
    // names from. The written datum is always the body's simulation sphere.
    if let Some(frame) = tf.frame {
        keys.set(KEY_GT_CITATION, GeoKeyValue::Ascii(frame.as_str().into()));
    }
    keys.set(KEY_GEOG_TYPE, GeoKeyValue::Short(USER_DEFINED));
    keys.set(KEY_GEOG_CITATION, GeoKeyValue::Ascii(citation.to_string()));
    keys.set(
        KEY_GEOG_ANGULAR_UNITS,
        GeoKeyValue::Short(ANGULAR_UNITS_DEGREE),
    );
    keys.set(
        KEY_GEOG_SEMI_MAJOR,
        GeoKeyValue::Double(vec![tf.body_radius_m]),
    );
    keys.set(
        KEY_GEOG_SEMI_MINOR,
        GeoKeyValue::Double(vec![tf.body_radius_m]),
    );
    keys.set(KEY_PROJECTED_CS_TYPE, GeoKeyValue::Short(USER_DEFINED));
    keys.set(KEY_PROJECTION, GeoKeyValue::Short(USER_DEFINED));
    keys.set(
        KEY_PROJ_COORD_TRANS,
        GeoKeyValue::Short(match tf.projection {
            Some(LocalProjection::Equirectangular) => COORD_TRANS_EQUIRECTANGULAR,
            Some(LocalProjection::Orthographic) => COORD_TRANS_ORTHOGRAPHIC,
            None => {
                return Err(tiff::TiffError::FormatError(
                    tiff::TiffFormatError::CompressedDataCorrupt(
                        "crop projection is not declared".into(),
                    ),
                ));
            }
        }),
    );
    keys.set(
        KEY_PROJ_LINEAR_UNITS,
        GeoKeyValue::Short(LINEAR_UNITS_METRE),
    );
    if tf.projection == Some(LocalProjection::Equirectangular) {
        keys.set(
            KEY_PROJ_STD_PARALLEL1,
            GeoKeyValue::Double(vec![tf.center_lat_deg]),
        );
    }
    keys.set(
        KEY_PROJ_CENTER_LONG,
        GeoKeyValue::Double(vec![tf.center_lon_deg]),
    );
    keys.set(
        KEY_PROJ_CENTER_LAT,
        GeoKeyValue::Double(vec![tf.center_lat_deg]),
    );

    // `CompressedDataCorrupt` is the only `TiffFormatError` variant carrying a free
    // message; the geo-key encoder's failures are ours, not the codec's, so the
    // message is what matters here rather than the variant.
    let (directory, doubles, ascii) = keys.serialize().map_err(|e| {
        tiff::TiffError::FormatError(tiff::TiffFormatError::CompressedDataCorrupt(format!(
            "geo key directory: {e}"
        )))
    })?;
    if !doubles.is_empty() {
        dir.write_tag(Tag::Unknown(TAG_GEO_DOUBLE_PARAMS), &doubles[..])?;
    }
    if !ascii.is_empty() {
        dir.write_tag(Tag::Unknown(TAG_GEO_ASCII_PARAMS), ascii.as_str())?;
    }
    dir.write_tag(Tag::Unknown(TAG_GEO_KEY_DIRECTORY), &directory[..])?;
    Ok(())
}

/// Why a raster's georeferencing could not be read.
///
/// Every variant names what is missing, because the caller's job is to tell a
/// human how to fix the file — not to fail quietly.
#[derive(Debug, Clone, PartialEq)]
pub enum GeoReadError {
    /// No `ModelPixelScaleTag`. The file is a plain TIFF: pixels, no position.
    NoPixelScale,
    /// No `ModelTiepointTag`.
    NoTiepoint,
    /// A tag was present but malformed (wrong arity, non-square pixels, an
    /// unsupported raster type).
    Malformed(&'static str),
}

impl std::fmt::Display for GeoReadError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoPixelScale => write!(
                f,
                "no ModelPixelScaleTag — this is a plain TIFF, not a GeoTIFF; \
                 re-run `cargo run -p lunco-assets -- process` to write georeferencing"
            ),
            Self::NoTiepoint => write!(f, "no ModelTiepointTag — pixel scale without an origin"),
            Self::Malformed(what) => write!(f, "malformed georeferencing tag: {what}"),
        }
    }
}

/// Read the georeferencing tags from a decoded TIFF.
///
/// Returns `Err` describing what is missing rather than a bare `None`: a raster
/// without tags must produce a message a human can act on.
pub fn read_geo_tags<R: Read + Seek>(
    dec: &mut tiff::decoder::Decoder<R>,
) -> Result<GeoTransform, GeoReadError> {
    let scale = dec
        .get_tag_f64_vec(Tag::Unknown(TAG_MODEL_PIXEL_SCALE))
        .map_err(|_| GeoReadError::NoPixelScale)?;
    if scale.len() < 2 {
        return Err(GeoReadError::Malformed("ModelPixelScale needs >= 2 values"));
    }
    let tie = dec
        .get_tag_f64_vec(Tag::Unknown(TAG_MODEL_TIEPOINT))
        .map_err(|_| GeoReadError::NoTiepoint)?;
    if tie.len() < 6 {
        return Err(GeoReadError::Malformed("ModelTiepoint needs 6 values"));
    }
    // Square pixels only — the whole pipeline speaks ONE spacing for both axes,
    // so an anisotropic raster must be rejected here, not sampled skewed.
    let (scale_x, scale_y) = (scale[0], scale[1]);
    if (scale_x - scale_y).abs() > 1e-9 * scale_x.abs().max(scale_y.abs()) {
        return Err(GeoReadError::Malformed(
            "non-square pixels (ModelPixelScale X != Y)",
        ));
    }

    // Resolve keys through the directory, never positionally. A third-party
    // GeoTIFF orders its doubles however it likes, so reading `doubles[2]` by
    // index would happily return a false-easting as a latitude.
    let doubles = dec
        .get_tag_f64_vec(Tag::Unknown(TAG_GEO_DOUBLE_PARAMS))
        .unwrap_or_default();
    let ascii = dec
        .get_tag_ascii_string(Tag::Unknown(TAG_GEO_ASCII_PARAMS))
        .unwrap_or_default();
    let directory = dec
        .get_tag_u16_vec(Tag::Unknown(TAG_GEO_KEY_DIRECTORY))
        .unwrap_or_default();
    let keys = GeoKeyDirectory::parse(&directory, &doubles, &ascii);
    let double_key = |id: u16| -> Option<f64> {
        keys.as_ref()
            .and_then(|k| k.get_double(id))
            .and_then(|v| v.first().copied())
    };

    // The tiepoint maps raster (I,J) → model (X,Y); a third-party raster may
    // anchor it anywhere, so shift back to the model position of raster (0,0).
    // +X is east and +Y is north with Y decreasing per row — hence the signs.
    let mut origin_x_m = tie[3] - tie[0] * scale_x;
    let mut origin_y_m = tie[4] + tie[1] * scale_y;
    // Absent means area-registered — that is the spec's (and GDAL's) default.
    let raster_type = keys
        .as_ref()
        .and_then(|k| k.get_short(KEY_GT_RASTER_TYPE))
        .unwrap_or(RASTER_TYPE_PIXEL_IS_AREA);
    match raster_type {
        RASTER_TYPE_PIXEL_IS_POINT => {}
        RASTER_TYPE_PIXEL_IS_AREA => {
            // Area-registered: the tiepoint anchors the OUTER corner of the
            // corner pixel, and the sample itself sits half a pixel inward.
            // Shift to the node-based convention the pipeline speaks — see the
            // module note for what half a pixel costs if this is skipped.
            origin_x_m += 0.5 * scale_x;
            origin_y_m -= 0.5 * scale_y;
        }
        _ => return Err(GeoReadError::Malformed("unsupported GTRasterType")),
    }

    Ok(GeoTransform {
        pixel_size_m: scale_x,
        origin_x_m,
        origin_y_m,
        // Absent is not an error: a third-party raster may carry a full EPSG code
        // instead of user-defined axes, and the radius is informational for us.
        body_radius_m: double_key(KEY_GEOG_SEMI_MAJOR).unwrap_or(0.0),
        center_lat_deg: double_key(KEY_PROJ_CENTER_LAT)
            .or_else(|| double_key(KEY_PROJ_STD_PARALLEL1))
            .unwrap_or(0.0),
        center_lon_deg: double_key(KEY_PROJ_CENTER_LONG).unwrap_or(0.0),
        projection: match keys
            .as_ref()
            .and_then(|k| k.get_short(KEY_PROJ_COORD_TRANS))
        {
            Some(COORD_TRANS_ORTHOGRAPHIC) => Some(LocalProjection::Orthographic),
            Some(COORD_TRANS_EQUIRECTANGULAR) => Some(LocalProjection::Equirectangular),
            _ => None,
        },
        // Exact-token match on GTCitation; absent or anything else → None. An
        // undeclared frame is UNKNOWN, not MOON_ME by assumption — ME and PA
        // disagree by ≈ 875 m and only provenance can tell them apart.
        frame: keys
            .as_ref()
            .and_then(|k| k.get_ascii(KEY_GT_CITATION))
            .and_then(GeoFrame::parse),
    })
}

/// `GDAL_NODATA` — the ASCII TIFF tag GDAL writes to declare which sample value
/// means "no measurement here".
pub const GDAL_NODATA_TAG: u16 = 42113;

/// No body's surface is this far from its datum (metres). Olympus Mons is 22 km;
/// the deepest lunar basin ~9 km. 10 000 km is four orders of magnitude of
/// headroom over any real relief, and still ~30 orders below the float sentinels
/// this rejects — no value is both plausible terrain and beyond this.
pub const MAX_PLAUSIBLE_ELEVATION_M: f64 = 1.0e7;

/// The raster's declared nodata value, if it states one.
pub fn read_gdal_nodata<R: Read + Seek>(dec: &mut tiff::decoder::Decoder<R>) -> Option<f64> {
    dec.get_tag_ascii_string(tiff::tags::Tag::Unknown(GDAL_NODATA_TAG))
        .ok()
        .and_then(|s| s.trim().parse::<f64>().ok())
}

/// Map a raw elevation sample to `NaN` when it is not a measurement.
///
/// **Nodata must become `NaN` at decode, because `NaN` is the only spelling of
/// "no value" the rest of the pipeline recognises.** Every downstream stage —
/// the nodata fill in `lunco-terrain-bake`, the resampler in `lunco-assets`, the
/// Catmull-Rom interpolant, the surface oracle — tests `is_finite()`. A sentinel
/// that is a finite float therefore reads as *terrain* the whole way down, and
/// nothing further along can distinguish it from a real elevation.
///
/// This lives here, in the crate both the writer and the reader already share,
/// because both decode rasters and each previously carried its own decode loop.
/// One of them getting this right is not enough.
///
/// Two independent tests, because either alone leaves a hole:
///
/// - **The declared value** (`GDAL_NODATA`). Authoritative, and the only thing
///   that catches an in-range sentinel like `-9999`, which is a perfectly
///   plausible elevation. Compared with a relative epsilon: the tag is ASCII and
///   rasters are often `f32`, so the stored sample is the tag's value
///   round-tripped through `f32` and rarely bit-equal.
/// - **The magnitude bound.** Rasters that omit the tag still use sentinels, and
///   the failure is silent and severe. `-3.4028226e38` (float `-FLT_MAX`, the
///   ESRI/GDAL default) survived as a "height": it saturated a big_space cell to
///   `i64::MIN`, and a terrain tile rebased by it produced vertices at `6.8e38`,
///   which overflows `f32` to infinity — an all-infinite vertex column whose
///   AABB half-extent is `NaN`, which is what finally trips `Aabb3d::new`'s
///   `half_size >= 0.0` assertion inside `bevy_picking`, an entire subsystem
///   away from the raster that caused it.
#[inline]
pub fn nodata_to_nan(v: f64, declared: Option<f64>) -> f64 {
    if !v.is_finite() || v.abs() > MAX_PLAUSIBLE_ELEVATION_M {
        return f64::NAN;
    }
    match declared {
        Some(nd) if (v - nd).abs() <= nd.abs().max(1.0) * 1e-6 => f64::NAN,
        _ => v,
    }
}

/// Why a single-band raster could not be decoded to elevations.
///
/// Deliberately NOT folded into [`GeoReadError`]: that one is `Clone + PartialEq`
/// (callers compare it in tests) and `tiff::TiffError` is neither.
#[derive(Debug)]
pub enum GrayDecodeError {
    /// The `tiff` crate refused the container or the pixel data.
    Tiff(tiff::TiffError),
    /// The raster decoded, but its samples are not a numeric Gray layout
    /// (e.g. RGB/palette) — there is no single elevation per pixel to read.
    UnsupportedSamples,
    /// The requested window lies outside the image or cannot be represented.
    InvalidWindow,
    /// The output sample buffer could not be allocated.
    Allocation,
}

impl std::fmt::Display for GrayDecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Tiff(e) => write!(f, "failed to decode GeoTIFF: {e}"),
            Self::UnsupportedSamples => {
                write!(f, "unsupported TIFF sample format (need numeric Gray)")
            }
            Self::InvalidWindow => write!(f, "invalid grayscale TIFF window"),
            Self::Allocation => write!(f, "cannot allocate grayscale TIFF window"),
        }
    }
}

impl std::error::Error for GrayDecodeError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Tiff(e) => Some(e),
            Self::UnsupportedSamples => None,
            Self::InvalidWindow => None,
            Self::Allocation => None,
        }
    }
}

/// Decode a rectangular sample window, reading only intersecting TIFF chunks.
/// Coordinates and dimensions are in source pixels; the result is row-major.
/// Nodata follows the same contract as [`decode_gray_f64`].
pub fn decode_gray_window_f64<R: Read + Seek>(
    reader: R,
    x: u32,
    y: u32,
    width: u32,
    height: u32,
) -> Result<Vec<f64>, GrayDecodeError> {
    let mut dec =
        tiff::decoder::Decoder::new(reader)?.with_limits(tiff::decoder::Limits::unlimited());
    let (image_width, image_height) = dec.dimensions()?;
    if !matches!(dec.colortype()?, tiff::ColorType::Gray(_)) {
        return Err(GrayDecodeError::UnsupportedSamples);
    }
    let end_x = x.checked_add(width).ok_or(GrayDecodeError::InvalidWindow)?;
    let end_y = y
        .checked_add(height)
        .ok_or(GrayDecodeError::InvalidWindow)?;
    if width == 0 || height == 0 || end_x > image_width || end_y > image_height {
        return Err(GrayDecodeError::InvalidWindow);
    }
    let count = (width as usize)
        .checked_mul(height as usize)
        .ok_or(GrayDecodeError::InvalidWindow)?;
    let nodata = read_gdal_nodata(&mut dec);
    let (chunk_width, chunk_height) = dec.chunk_dimensions();
    if chunk_width == 0 || chunk_height == 0 {
        return Err(GrayDecodeError::InvalidWindow);
    }
    let chunks_across = image_width.div_ceil(chunk_width);
    let mut out = Vec::new();
    out.try_reserve_exact(count)
        .map_err(|_| GrayDecodeError::Allocation)?;
    out.resize(count, 0.0);
    for cy in y / chunk_height..=(end_y - 1) / chunk_height {
        for cx in x / chunk_width..=(end_x - 1) / chunk_width {
            let index = cy
                .checked_mul(chunks_across)
                .and_then(|v| v.checked_add(cx))
                .ok_or(GrayDecodeError::InvalidWindow)?;
            let (cw, ch) = dec.chunk_data_dimensions(index);
            let samples = numeric_gray_samples(dec.read_chunk(index)?)?;
            if samples.len() != (cw as usize).saturating_mul(ch as usize) {
                return Err(GrayDecodeError::UnsupportedSamples);
            }
            let origin_x = cx * chunk_width;
            let origin_y = cy * chunk_height;
            for sy in y.max(origin_y)..end_y.min(origin_y + ch) {
                for sx in x.max(origin_x)..end_x.min(origin_x + cw) {
                    let src = (sy - origin_y) as usize * cw as usize + (sx - origin_x) as usize;
                    let dst = (sy - y) as usize * width as usize + (sx - x) as usize;
                    out[dst] = nodata_to_nan(samples[src], nodata);
                }
            }
        }
    }
    Ok(out)
}

fn numeric_gray_samples(
    result: tiff::decoder::DecodingResult,
) -> Result<Vec<f64>, GrayDecodeError> {
    use tiff::decoder::DecodingResult as D;
    Ok(match result {
        D::F32(v) => v.into_iter().map(f64::from).collect(),
        D::F64(v) => v,
        D::U8(v) => v.into_iter().map(f64::from).collect(),
        D::I16(v) => v.into_iter().map(f64::from).collect(),
        D::U16(v) => v.into_iter().map(f64::from).collect(),
        D::I32(v) => v.into_iter().map(f64::from).collect(),
        D::U32(v) => v.into_iter().map(f64::from).collect(),
        _ => return Err(GrayDecodeError::UnsupportedSamples),
    })
}

impl From<tiff::TiffError> for GrayDecodeError {
    fn from(e: tiff::TiffError) -> Self {
        Self::Tiff(e)
    }
}

/// Decode a single-band GeoTIFF to row-major `f64` samples.
/// Returns `(width, height, samples[row * width + col])`.
///
/// **This is the one decode core.** It used to exist twice — once in
/// `lunco-terrain-bake::dem` (the runtime reader) and once in
/// `lunco-assets::process` (the offline writer's own re-read) — and the copies
/// drifted: only one carried the `Limits::unlimited()` fix, so the reader failed
/// on exactly the LROC rasters the pipeline exists for. Both now call this.
///
/// Two things are decided HERE so no caller can get them wrong:
///
/// - **Limits are lifted.** LROC/NAC DTMs ship as a SINGLE giant strip (the
///   2 m/px Apollo 15 product is a 2555×14311 float32 raster ≈ 146 MB in one
///   strip), which blows past the `tiff` crate's default 128 MB
///   `intermediate_buffer_size`. The ceiling buys no safety on a file already
///   fully in memory — only an unreadable raster.
/// - **Nodata becomes `NaN`** ([`nodata_to_nan`]), read from `GDAL_NODATA`
///   *before* the pixels because `read_image` advances the decoder. Everything
///   downstream tests `is_finite()`, so a finite sentinel that escapes here is
///   indistinguishable from terrain.
///
/// Sample-count validation is the caller's: only it knows whether a short read
/// is fatal or recoverable.
pub fn decode_gray_f64<R: Read + Seek>(
    reader: R,
) -> Result<(usize, usize, Vec<f64>), GrayDecodeError> {
    let mut dec =
        tiff::decoder::Decoder::new(reader)?.with_limits(tiff::decoder::Limits::unlimited());
    let (w, h) = dec.dimensions()?;
    let (w, h) = (w as usize, h as usize);

    let declared_nodata = read_gdal_nodata(&mut dec);

    let samples = numeric_gray_samples(dec.read_image()?)?;

    let samples = samples
        .into_iter()
        .map(|v| nodata_to_nan(v, declared_nodata))
        .collect();
    Ok((w, h, samples))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grayscale_window_crosses_strips_and_preserves_nodata() {
        use std::io::Cursor;
        use tiff::encoder::{TiffEncoder, colortype};
        let mut bytes = Vec::new();
        {
            let mut encoder = TiffEncoder::new(Cursor::new(&mut bytes)).unwrap();
            let mut image = encoder.new_image::<colortype::Gray32Float>(5, 5).unwrap();
            image.rows_per_strip(2).unwrap();
            let mut samples: Vec<f32> = (0..25).map(|v| v as f32).collect();
            samples[12] = f32::MAX;
            image.write_data(&samples).unwrap();
        }
        let out = decode_gray_window_f64(Cursor::new(&bytes), 1, 1, 3, 3).unwrap();
        assert_eq!(&out[..4], &[6.0, 7.0, 8.0, 11.0]);
        assert!(out[4].is_nan());
        assert_eq!(&out[5..], &[13.0, 16.0, 17.0, 18.0]);
        assert!(matches!(
            decode_gray_window_f64(Cursor::new(&bytes), 4, 0, 2, 1),
            Err(GrayDecodeError::InvalidWindow)
        ));
    }

    #[test]
    fn grayscale_window_crosses_tiles_and_padded_edges() {
        use std::io::Cursor;
        // A tiny uncompressed float TIFF with four 16x16 tiles. The last
        // row and column of tiles contain padding beyond the 18x18 image.
        let entries: [(u16, u16, u32, u32); 12] = [
            (256, 4, 1, 18),
            (257, 4, 1, 18),
            (258, 3, 1, 32),
            (259, 3, 1, 1),
            (262, 3, 1, 1),
            (277, 3, 1, 1),
            (284, 3, 1, 1),
            (322, 4, 1, 16),
            (323, 4, 1, 16),
            (324, 4, 4, 158),
            (325, 4, 4, 174),
            (339, 3, 1, 3),
        ];
        let mut bytes = b"II\x2a\x00\x08\x00\x00\x00".to_vec();
        bytes.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        for (tag, ty, count, value) in entries {
            bytes.extend_from_slice(&tag.to_le_bytes());
            bytes.extend_from_slice(&ty.to_le_bytes());
            bytes.extend_from_slice(&count.to_le_bytes());
            bytes.extend_from_slice(&value.to_le_bytes());
        }
        bytes.extend_from_slice(&0u32.to_le_bytes());
        for tile in 0..4u32 {
            bytes.extend_from_slice(&(190 + tile * 1024).to_le_bytes());
        }
        for _ in 0..4 {
            bytes.extend_from_slice(&1024u32.to_le_bytes());
        }
        for tile_y in 0..2 {
            for tile_x in 0..2 {
                for row in 0..16 {
                    for col in 0..16 {
                        let value = ((tile_y * 16 + row) * 100 + tile_x * 16 + col) as f32;
                        bytes.extend_from_slice(&value.to_le_bytes());
                    }
                }
            }
        }
        let out = decode_gray_window_f64(Cursor::new(bytes), 15, 15, 3, 3).unwrap();
        assert_eq!(
            out,
            [
                1515.0, 1516.0, 1517.0, 1615.0, 1616.0, 1617.0, 1715.0, 1716.0, 1717.0
            ]
        );
    }

    /// The sentinel that actually shipped in a lunar DEM and reached the surface
    /// oracle as a height. It is finite, so `is_finite()` alone never caught it.
    #[test]
    fn float_max_sentinel_is_nodata_even_when_undeclared() {
        let esri: f64 = -3.4028226550889045e38;
        assert!(
            esri.is_finite(),
            "the whole problem: the sentinel is finite"
        );
        assert!(nodata_to_nan(esri, None).is_nan());
        assert!(nodata_to_nan(f64::from(f32::MAX), None).is_nan());
    }

    /// A declared in-range sentinel is only catchable via the tag, and must
    /// survive the f32 round-trip the raster stores it through.
    #[test]
    fn declared_nodata_matches_through_f32_rounding() {
        let stored = f64::from(-9999.0f32);
        assert!(nodata_to_nan(stored, Some(-9999.0)).is_nan());
        // Undeclared, the same value is a perfectly ordinary elevation.
        assert_eq!(nodata_to_nan(stored, None), stored);
    }

    /// Real lunar elevations — including the deepest basin and a high datum —
    /// must pass through untouched.
    #[test]
    fn real_elevations_survive() {
        for v in [0.0, -9000.0, 1200.0, 22_000.0, -1946.0] {
            assert_eq!(nodata_to_nan(v, Some(-3.4028226550889045e38)), v, "{v} m");
        }
    }

    /// Node-based spacing: the extent must span corner to corner, so `res - 1`
    /// intervals cover it. The Apollo 15 crop is the live case — 1002 m over 512
    /// samples — and getting this wrong scales the whole terrain by 512/511.
    #[test]
    fn centred_square_is_node_based() {
        let tf = GeoTransform::centred_square(1002.0, 512, 1737.0e3, 26.0371, 3.6584);
        assert!((tf.pixel_size_m - 1002.0 / 511.0).abs() < 1e-9);
        assert!((tf.origin_x_m + 501.0).abs() < 1e-9);
        assert!((tf.origin_y_m - 501.0).abs() < 1e-9);
        assert!((tf.extent_m(512) - 1002.0).abs() < 1e-9);
    }

    /// A single-sample raster has no interval to divide by; it must not produce
    /// an infinite pixel size.
    #[test]
    fn degenerate_single_sample_raster_does_not_divide_by_zero() {
        let tf = GeoTransform::centred_square(10.0, 1, 1737.0e3, 0.0, 0.0);
        assert!(tf.pixel_size_m.is_finite());
    }

    /// The error must name the fix, because it is the only thing a human reading
    /// a log has to go on.
    #[test]
    fn missing_scale_error_names_the_remedy() {
        let msg = GeoReadError::NoPixelScale.to_string();
        assert!(msg.contains("plain TIFF"), "{msg}");
        assert!(msg.contains("lunco-assets"), "{msg}");
    }

    /// ROUND TRIP THROUGH THE REAL CODEC.
    ///
    /// The point of this crate is that what we write, we can read. Asserting on
    /// the key array in isolation would prove only that I can build a Vec — it
    /// would not catch a wrong tag type, a bad ASCII terminator, or a directory
    /// whose key count disagrees with its entries, all of which produce a file
    /// that opens fine and georeferences wrongly.
    #[test]
    fn tags_written_are_tags_read() {
        use std::io::Cursor;
        use tiff::encoder::{TiffEncoder, colortype};

        let res = 512usize;
        let want = GeoTransform::centred_square(1002.0, res, 1737.0e3, 26.0371, 3.6584)
            .with_frame(GeoFrame::MoonMe);

        let mut buf = Vec::new();
        {
            let mut enc = TiffEncoder::new(Cursor::new(&mut buf)).unwrap();
            let mut img = enc
                .new_image::<colortype::Gray32Float>(res as u32, res as u32)
                .unwrap();
            write_geo_tags(img.encoder(), &want, "Moon 2000").unwrap();
            img.write_data(&vec![0f32; res * res]).unwrap();
        }

        let mut dec = tiff::decoder::Decoder::new(Cursor::new(&buf)).unwrap();
        let got = read_geo_tags(&mut dec).expect("tags must read back");

        assert!(
            (got.pixel_size_m - want.pixel_size_m).abs() < 1e-9,
            "pixel size: {got:?}"
        );
        assert!(
            (got.origin_x_m - want.origin_x_m).abs() < 1e-9,
            "origin x: {got:?}"
        );
        assert!(
            (got.origin_y_m - want.origin_y_m).abs() < 1e-9,
            "origin y: {got:?}"
        );
        assert!(
            (got.body_radius_m - want.body_radius_m).abs() < 1e-6,
            "body radius: {got:?}"
        );
        // The extent must survive the trip — this is the number `metadata.yaml`
        // used to carry, and the whole reason the sidecar can go away.
        assert!((got.extent_m(res) - 1002.0).abs() < 1e-6, "extent: {got:?}");
        // So must the frame declaration — ME vs PA is 875 m of silent offset.
        assert_eq!(got.frame, Some(GeoFrame::MoonMe), "frame: {got:?}");
    }

    /// A raster that declares no frame — or a citation that is not a frame
    /// token — must read back `None`. Unknown stays unknown; MOON_ME is a fact
    /// about a source product, never a default.
    #[test]
    fn undeclared_frame_reads_back_unknown() {
        use std::io::Cursor;
        use tiff::encoder::{TiffEncoder, colortype};

        let res = 4usize;
        let tf = GeoTransform::centred_square(8.0, res, 1737.0e3, 0.0, 0.0);
        assert_eq!(tf.frame, None);

        let mut buf = Vec::new();
        {
            let mut enc = TiffEncoder::new(Cursor::new(&mut buf)).unwrap();
            let mut img = enc
                .new_image::<colortype::Gray32Float>(res as u32, res as u32)
                .unwrap();
            write_geo_tags(img.encoder(), &tf, "Moon 2000").unwrap();
            img.write_data(&[0f32; 16]).unwrap();
        }
        let mut dec = tiff::decoder::Decoder::new(Cursor::new(&buf)).unwrap();
        let got = read_geo_tags(&mut dec).expect("tags must read back");
        assert_eq!(got.frame, None, "{got:?}");
    }

    /// The token round-trip in isolation: every frame parses back, and any other
    /// string is rejected rather than coerced.
    #[test]
    fn frame_tokens_parse_exactly() {
        assert_eq!(GeoFrame::parse("MOON_ME"), Some(GeoFrame::MoonMe));
        assert_eq!(GeoFrame::parse("MOON_PA"), Some(GeoFrame::MoonPa));
        assert_eq!(GeoFrame::parse("WGS84"), Some(GeoFrame::Wgs84));
        assert_eq!(GeoFrame::Wgs84.body_naif(), 399);
        assert_eq!(GeoFrame::parse("wgs84"), None);
        assert_eq!(GeoFrame::parse("moon_me"), None);
        assert_eq!(GeoFrame::parse("Moon 2000"), None);
    }

    /// A GDAL-default third-party raster: area-registered, tiepoint not at
    /// raster (0,0). The reader must land the corner SAMPLE at the node-based
    /// position — half a pixel inward of the tiepoint's outer-corner anchor —
    /// or every height is off by half a rover width.
    #[test]
    fn area_registered_raster_converts_to_node_based() {
        use std::io::Cursor;
        use tiff::encoder::{TiffEncoder, colortype};

        let mut buf = Vec::new();
        {
            let mut enc = TiffEncoder::new(Cursor::new(&mut buf)).unwrap();
            let mut img = enc.new_image::<colortype::Gray32Float>(4, 4).unwrap();
            let dir = img.encoder();
            dir.write_tag(Tag::Unknown(TAG_MODEL_PIXEL_SCALE), &[2.0, 2.0, 0.0][..])
                .unwrap();
            // Tiepoint at raster (1, 2), not the origin.
            dir.write_tag(
                Tag::Unknown(TAG_MODEL_TIEPOINT),
                &[1.0, 2.0, 0.0, 100.0, 200.0, 0.0][..],
            )
            .unwrap();
            let mut keys = GeoKeyDirectory::new();
            keys.set(KEY_GT_MODEL_TYPE, GeoKeyValue::Short(MODEL_TYPE_PROJECTED));
            keys.set(
                KEY_GT_RASTER_TYPE,
                GeoKeyValue::Short(RASTER_TYPE_PIXEL_IS_AREA),
            );
            let (directory, _, _) = keys.serialize().unwrap();
            dir.write_tag(Tag::Unknown(TAG_GEO_KEY_DIRECTORY), &directory[..])
                .unwrap();
            img.write_data(&[0f32; 16]).unwrap();
        }

        let mut dec = tiff::decoder::Decoder::new(Cursor::new(&buf)).unwrap();
        let got = read_geo_tags(&mut dec).expect("tags must read");
        // Raster (0,0)'s outer corner is at (100 - 1*2, 200 + 2*2); the sample
        // sits (+1, -1) inward of it.
        assert!((got.origin_x_m - 99.0).abs() < 1e-9, "origin x: {got:?}");
        assert!((got.origin_y_m - 203.0).abs() < 1e-9, "origin y: {got:?}");
        assert!((got.pixel_size_m - 2.0).abs() < 1e-9, "pixel size: {got:?}");
    }

    /// Non-square pixels have no single spacing to hand the pipeline; the file
    /// must be rejected, not sampled skewed.
    #[test]
    fn anisotropic_pixels_are_rejected() {
        use std::io::Cursor;
        use tiff::encoder::{TiffEncoder, colortype};

        let mut buf = Vec::new();
        {
            let mut enc = TiffEncoder::new(Cursor::new(&mut buf)).unwrap();
            let mut img = enc.new_image::<colortype::Gray32Float>(4, 4).unwrap();
            let dir = img.encoder();
            dir.write_tag(Tag::Unknown(TAG_MODEL_PIXEL_SCALE), &[2.0, 3.0, 0.0][..])
                .unwrap();
            dir.write_tag(
                Tag::Unknown(TAG_MODEL_TIEPOINT),
                &[0.0, 0.0, 0.0, 0.0, 0.0, 0.0][..],
            )
            .unwrap();
            img.write_data(&[0f32; 16]).unwrap();
        }
        let mut dec = tiff::decoder::Decoder::new(Cursor::new(&buf)).unwrap();
        assert!(matches!(
            read_geo_tags(&mut dec),
            Err(GeoReadError::Malformed(_))
        ));
    }

    /// A plain TIFF — what we shipped until 2026-07-19 — must fail with the
    /// actionable error, not silently read as a zero-origin frame.
    #[test]
    fn plain_tiff_reports_missing_georeferencing() {
        use std::io::Cursor;
        use tiff::encoder::{TiffEncoder, colortype};

        let mut buf = Vec::new();
        {
            let mut enc = TiffEncoder::new(Cursor::new(&mut buf)).unwrap();
            enc.write_image::<colortype::Gray32Float>(4, 4, &[0f32; 16])
                .unwrap();
        }
        let mut dec = tiff::decoder::Decoder::new(Cursor::new(&buf)).unwrap();
        assert_eq!(read_geo_tags(&mut dec), Err(GeoReadError::NoPixelScale));
    }
}
