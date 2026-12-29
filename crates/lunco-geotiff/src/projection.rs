//! Source projections shared by offline raster consumers.
//!
//! A source raster is placed by its own GeoKeys: a spherical planetary
//! projection, WGS84 geographic coordinates (EPSG:4326), or a transverse
//! Mercator grid such as UTM (EPSG:326xx/327xx). The simulator's bodies are
//! spheres whose latitude and longitude are the source datum's geodetic
//! coordinates, so [`SourceRaster::pixel_at`] takes body latitude/longitude and
//! evaluates the source projection on the source datum.

use super::*;
use std::io::{Read, Seek};

/// `GTModelType` = geographic latitude/longitude.
const MODEL_TYPE_GEOGRAPHIC: u16 = 2;
/// EPSG:4326, WGS84 geographic coordinates.
const EPSG_WGS84_GEOGRAPHIC: u16 = 4326;
/// `CT_TransverseMercator`.
const COORD_TRANS_TRANSVERSE_MERCATOR: u16 = 1;
const KEY_GEOG_INV_FLATTENING: u16 = 2059;
const KEY_PROJ_NAT_ORIGIN_LONG: u16 = 3080;
const KEY_PROJ_FALSE_EASTING: u16 = 3082;
const KEY_PROJ_FALSE_NORTHING: u16 = 3083;
const KEY_PROJ_SCALE_AT_NAT_ORIGIN: u16 = 3092;
const KEY_PROJ_STRAIGHT_VERT_POLE_LONG: u16 = 3095;
/// UTM zones on WGS84: north 32601..=32660, south 32701..=32760.
const UTM_SCALE: f64 = 0.9996;
const UTM_FALSE_EASTING_M: f64 = 500_000.0;
const UTM_SOUTH_FALSE_NORTHING_M: f64 = 10_000_000.0;

/// The reference surface a source raster's coordinates are defined on.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Datum {
    /// Equatorial semi-axis, metres.
    pub semi_major_m: f64,
    /// Polar semi-axis, metres. Equal to the semi-major axis on a sphere.
    pub semi_minor_m: f64,
}

impl Datum {
    /// The WGS84 ellipsoid.
    pub fn wgs84() -> Self {
        let a = lunco_celestial_data::WGS84_SEMI_MAJOR_M;
        Self {
            semi_major_m: a,
            semi_minor_m: a * (1.0 - 1.0 / lunco_celestial_data::WGS84_INVERSE_FLATTENING),
        }
    }

    /// A sphere of the given radius.
    pub fn sphere(radius_m: f64) -> Self {
        Self {
            semi_major_m: radius_m,
            semi_minor_m: radius_m,
        }
    }

    /// True when both semi-axes agree to the precision a sphere is authored at.
    pub fn is_sphere(&self) -> bool {
        (self.semi_major_m - self.semi_minor_m).abs() <= self.semi_major_m * 1e-12
    }

    /// Whether the raster lies on a body of this mean radius: a sphere must be
    /// the body's own, and an ellipsoid is Earth's.
    pub fn check_body(&self, radius_m: f64, earth: bool) -> Result<(), String> {
        if !self.is_sphere() {
            return if earth {
                Ok(())
            } else {
                Err("an ellipsoidal (WGS84) source needs a site on Earth".into())
            };
        }
        let sphere = self.semi_major_m;
        if (sphere - radius_m).abs() > radius_m * 1e-6 {
            return Err(format!(
                "the source's sphere radius {sphere} m differs from the site body's {radius_m} m"
            ));
        }
        Ok(())
    }

    /// Flattening `(a - b) / a`.
    pub fn flattening(&self) -> f64 {
        (self.semi_major_m - self.semi_minor_m) / self.semi_major_m
    }

    fn valid(&self) -> bool {
        self.semi_major_m.is_finite()
            && self.semi_minor_m.is_finite()
            && self.semi_major_m > 0.0
            && self.semi_minor_m > 0.0
            && self.semi_minor_m <= self.semi_major_m
    }
}

/// Supported source projections. All parameters are read from standard GeoKeys.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RasterProjection {
    /// Spherical polar stereographic, with an explicit polar origin and scale.
    PolarStereographic {
        /// True for a north-polar origin.
        north: bool,
        /// Pole longitude, degrees east.
        longitude_deg: f64,
        /// Scale at the pole.
        scale: f64,
    },
    /// Spherical equirectangular projection.
    Equirectangular {
        /// Standard parallel in degrees.
        parallel_deg: f64,
        /// Natural origin latitude, degrees.
        latitude_deg: f64,
        /// Natural origin longitude, degrees east.
        longitude_deg: f64,
    },
    /// Spherical orthographic projection centred at the given site.
    Orthographic {
        /// Latitude of the tangent point, degrees.
        latitude_deg: f64,
        /// Longitude of the tangent point, degrees east.
        longitude_deg: f64,
    },
    /// Geographic coordinates: raster axes are longitude and latitude in
    /// degrees (EPSG:4326 for Copernicus DEM tiles).
    Geographic,
    /// Transverse Mercator on the source datum (UTM for Sentinel-2 tiles).
    TransverseMercator {
        /// Natural origin latitude, degrees.
        latitude_deg: f64,
        /// Central meridian, degrees east.
        longitude_deg: f64,
        /// Scale on the central meridian.
        scale: f64,
    },
}

/// Source sample placement and CRS, independent of raster sample type.
///
/// `pixel_size`, `origin`, and `false_origin` are in the projection's units:
/// metres for projected rasters, degrees for [`RasterProjection::Geographic`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SourceRaster {
    /// Reference surface the projection is evaluated on.
    pub datum: Datum,
    /// Source pixel size along each axis.
    pub pixel_size: [f64; 2],
    /// Coordinate of sample (0,0), after area/point normalization.
    pub origin: [f64; 2],
    /// False easting and northing.
    pub false_origin: [f64; 2],
    /// Projection read from the GeoKey directory.
    pub projection: RasterProjection,
}

impl SourceRaster {
    /// Project a body latitude/longitude into fractional source sample
    /// coordinates.
    pub fn pixel_at(&self, latitude_deg: f64, longitude_deg: f64) -> [f64; 2] {
        let radius_m = self.datum.semi_major_m;
        let latitude = latitude_deg.to_radians();
        let (x, y) = match self.projection {
            RasterProjection::Geographic => {
                let offset = (longitude_deg - self.origin[0]).rem_euclid(360.0);
                return [
                    offset / self.pixel_size[0],
                    (self.origin[1] - latitude_deg) / self.pixel_size[1],
                ];
            }
            RasterProjection::TransverseMercator {
                latitude_deg: origin_lat,
                longitude_deg: origin_lon,
                scale,
            } => transverse_mercator(
                &self.datum,
                origin_lat,
                origin_lon,
                scale,
                latitude_deg,
                longitude_deg,
            ),
            RasterProjection::PolarStereographic {
                north,
                longitude_deg: origin,
                scale,
            } => {
                let longitude = (longitude_deg - origin).to_radians();
                let sign = if north { 1.0 } else { -1.0 };
                let rho = 2.0
                    * radius_m
                    * scale
                    * libm::tan(std::f64::consts::FRAC_PI_4 - sign * latitude / 2.0);
                (
                    rho * libm::sin(longitude),
                    -sign * rho * libm::cos(longitude),
                )
            }
            RasterProjection::Equirectangular {
                parallel_deg,
                latitude_deg: origin_lat,
                longitude_deg: origin_lon,
            } => {
                let longitude = (longitude_deg - origin_lon + 180.0).rem_euclid(360.0) - 180.0;
                (
                    radius_m * longitude.to_radians() * libm::cos(parallel_deg.to_radians()),
                    radius_m * (latitude_deg - origin_lat).to_radians(),
                )
            }
            RasterProjection::Orthographic {
                latitude_deg,
                longitude_deg: origin_lon,
            } => {
                let center_lat = latitude_deg.to_radians();
                let delta_lon = (longitude_deg - origin_lon).to_radians();
                let visible = libm::sin(center_lat) * libm::sin(latitude)
                    + libm::cos(center_lat) * libm::cos(latitude) * libm::cos(delta_lon);
                if visible < 0.0 {
                    return [f64::NAN, f64::NAN];
                }
                (
                    radius_m * libm::cos(latitude) * libm::sin(delta_lon),
                    radius_m
                        * (libm::cos(center_lat) * libm::sin(latitude)
                            - libm::sin(center_lat) * libm::cos(latitude) * libm::cos(delta_lon)),
                )
            }
        };
        [
            (x + self.false_origin[0] - self.origin[0]) / self.pixel_size[0],
            (self.origin[1] - y - self.false_origin[1]) / self.pixel_size[1],
        ]
    }
}

/// Forward transverse Mercator on an ellipsoid (Krüger series to fourth order
/// in the third flattening, Karney 2011). Sub-millimetre within a UTM zone; on
/// a sphere the series reduces to the exact spherical projection.
fn transverse_mercator(
    datum: &Datum,
    origin_lat_deg: f64,
    origin_lon_deg: f64,
    scale: f64,
    latitude_deg: f64,
    longitude_deg: f64,
) -> (f64, f64) {
    let f = datum.flattening();
    let n = f / (2.0 - f);
    let (n2, n3, n4) = (n * n, n * n * n, n * n * n * n);
    let rectifying = datum.semi_major_m / (1.0 + n) * (1.0 + n2 / 4.0 + n4 / 64.0);
    let alpha = [
        n / 2.0 - 2.0 * n2 / 3.0 + 5.0 * n3 / 16.0 + 41.0 * n4 / 180.0,
        13.0 * n2 / 48.0 - 3.0 * n3 / 5.0 + 557.0 * n4 / 1440.0,
        61.0 * n3 / 240.0 - 103.0 * n4 / 140.0,
        49_561.0 * n4 / 161_280.0,
    ];
    let e = (f * (2.0 - f)).sqrt();
    let gauss = |latitude: f64, delta_lon: f64| -> (f64, f64) {
        let sin_lat = libm::sin(latitude);
        let t = libm::sinh(libm::atanh(sin_lat) - e * libm::atanh(e * sin_lat));
        let xi = libm::atan2(t, libm::cos(delta_lon));
        let eta = libm::atanh(libm::sin(delta_lon) / (1.0 + t * t).sqrt());
        let (mut x, mut y) = (eta, xi);
        for (j, a) in alpha.iter().enumerate() {
            let k = 2.0 * (j + 1) as f64;
            x += a * libm::cos(k * xi) * libm::sinh(k * eta);
            y += a * libm::sin(k * xi) * libm::cosh(k * eta);
        }
        (x, y)
    };
    let delta_lon =
        ((longitude_deg - origin_lon_deg + 180.0).rem_euclid(360.0) - 180.0).to_radians();
    let (eta, xi) = gauss(latitude_deg.to_radians(), delta_lon);
    let (_, xi0) = gauss(origin_lat_deg.to_radians(), 0.0);
    (scale * rectifying * eta, scale * rectifying * (xi - xi0))
}

/// Invert the crop-centred equirectangular CRS written by `write_geo_tags`.
pub fn equirectangular_geographic_offset(
    radius_m: f64,
    lat_deg: f64,
    lon_deg: f64,
    east: f64,
    north: f64,
) -> [f64; 2] {
    [
        lat_deg + (north / radius_m).to_degrees(),
        (lon_deg + (east / (radius_m * libm::cos(lat_deg.to_radians()))).to_degrees())
            .rem_euclid(360.0),
    ]
}

/// Invert the spherical orthographic projection at a site tangent plane.
/// Returns `None` for invalid inputs or points outside the visible hemisphere.
pub fn orthographic_geographic_offset(
    radius_m: f64,
    lat_deg: f64,
    lon_deg: f64,
    east: f64,
    north: f64,
) -> Option<[f64; 2]> {
    if !radius_m.is_finite()
        || radius_m <= 0.0
        || !lat_deg.is_finite()
        || lat_deg.abs() > 90.0
        || !lon_deg.is_finite()
        || !east.is_finite()
        || !north.is_finite()
    {
        return None;
    }
    let x = east / radius_m;
    let y = north / radius_m;
    let radial_squared = 1.0 - x * x - y * y;
    if radial_squared < 0.0 {
        return None;
    }
    let z = radial_squared.sqrt();
    let lat = lat_deg.to_radians();
    let lon = lon_deg.to_radians();
    let ux = z * libm::cos(lat) * libm::cos(lon)
        - x * libm::sin(lon)
        - y * libm::sin(lat) * libm::cos(lon);
    let uy = z * libm::cos(lat) * libm::sin(lon) + x * libm::cos(lon)
        - y * libm::sin(lat) * libm::sin(lon);
    let uz = z * libm::sin(lat) + y * libm::cos(lat);
    Some([
        libm::asin(uz.clamp(-1.0, 1.0)).to_degrees(),
        libm::atan2(uy, ux).to_degrees().rem_euclid(360.0),
    ])
}

/// Resolved CRS keys before the pixel grid is applied.
struct SourceCrs {
    datum: Datum,
    projection: RasterProjection,
    false_origin: [f64; 2],
    geographic: bool,
}

/// Read a source raster's CRS and pixel grid. A plain TIFF has no CRS;
/// incomplete, unsupported, or inconsistent authored georeferencing is an
/// error. Spherical planetary projections require a spherical datum;
/// geographic and transverse Mercator sources may use the WGS84 ellipsoid.
pub fn read_source_raster<R: Read + Seek>(
    dec: &mut tiff::decoder::Decoder<R>,
) -> Result<Option<SourceRaster>, GeoReadError> {
    if dec.get_tag_f64_vec(Tag::Unknown(34264)).is_ok() {
        return Err(GeoReadError::Malformed(
            "matrix raster transforms are unsupported; provide scale and tiepoint georeferencing",
        ));
    }
    let directory = dec.get_tag_u16_vec(Tag::Unknown(TAG_GEO_KEY_DIRECTORY));
    let has_scale = dec
        .get_tag_f64_vec(Tag::Unknown(TAG_MODEL_PIXEL_SCALE))
        .is_ok();
    if directory.is_err() && !has_scale {
        return Ok(None);
    }
    let directory = directory.map_err(|_| GeoReadError::Malformed("missing GeoKey directory"))?;
    let doubles = dec
        .get_tag_f64_vec(Tag::Unknown(TAG_GEO_DOUBLE_PARAMS))
        .unwrap_or_default();
    let ascii = dec
        .get_tag_ascii_string(Tag::Unknown(TAG_GEO_ASCII_PARAMS))
        .unwrap_or_default();
    let keys = GeoKeyDirectory::parse(&directory, &doubles, &ascii)
        .ok_or(GeoReadError::Malformed("invalid GeoKey directory"))?;
    let crs = match keys.get_short(KEY_GT_MODEL_TYPE) {
        Some(MODEL_TYPE_GEOGRAPHIC) => read_geographic_crs(&keys)?,
        Some(MODEL_TYPE_PROJECTED) => read_projected_crs(&keys)?,
        _ => {
            return Err(GeoReadError::Malformed(
                "GTModelType must be projected or geographic",
            ));
        }
    };
    let scale = dec
        .get_tag_f64_vec(Tag::Unknown(TAG_MODEL_PIXEL_SCALE))
        .map_err(|_| GeoReadError::NoPixelScale)?;
    let tie = dec
        .get_tag_f64_vec(Tag::Unknown(TAG_MODEL_TIEPOINT))
        .map_err(|_| GeoReadError::NoTiepoint)?;
    if scale.len() < 2
        || tie.len() < 6
        || !scale.iter().all(|v| v.is_finite())
        || !tie.iter().all(|v| v.is_finite())
        || scale[0] <= 0.0
        || scale[1] <= 0.0
    {
        return Err(GeoReadError::Malformed(
            "invalid source pixel scale or tiepoint",
        ));
    }
    if crs.geographic && (scale[0] >= 360.0 || scale[1] >= 180.0) {
        return Err(GeoReadError::Malformed(
            "geographic pixel scale must be in degrees",
        ));
    }
    let shift = match keys
        .get_short(KEY_GT_RASTER_TYPE)
        .unwrap_or(RASTER_TYPE_PIXEL_IS_AREA)
    {
        RASTER_TYPE_PIXEL_IS_AREA => 0.5,
        RASTER_TYPE_PIXEL_IS_POINT => 0.0,
        _ => return Err(GeoReadError::Malformed("unsupported raster registration")),
    };
    Ok(Some(SourceRaster {
        datum: crs.datum,
        pixel_size: [scale[0], scale[1]],
        origin: [
            tie[3] - tie[0] * scale[0] + shift * scale[0],
            tie[4] + tie[1] * scale[1] - shift * scale[1],
        ],
        false_origin: crs.false_origin,
        projection: crs.projection,
    }))
}

fn finite_key(keys: &GeoKeyDirectory, id: u16) -> Option<f64> {
    keys.get_double(id)
        .and_then(|v| v.first().copied())
        .filter(|v| v.is_finite())
}

fn required_key(keys: &GeoKeyDirectory, id: u16) -> Result<f64, GeoReadError> {
    finite_key(keys, id).ok_or(GeoReadError::Malformed(
        "required finite projection parameter is missing",
    ))
}

/// The user-defined datum from semi-axes or inverse flattening.
fn user_defined_datum(keys: &GeoKeyDirectory) -> Result<Datum, GeoReadError> {
    let major = required_key(keys, KEY_GEOG_SEMI_MAJOR)?;
    let minor = match finite_key(keys, KEY_GEOG_SEMI_MINOR) {
        Some(minor) => minor,
        None => {
            let inverse = required_key(keys, KEY_GEOG_INV_FLATTENING)?;
            if inverse <= 0.0 {
                return Err(GeoReadError::Malformed(
                    "inverse flattening must be positive",
                ));
            }
            major * (1.0 - 1.0 / inverse)
        }
    };
    let datum = Datum {
        semi_major_m: major,
        semi_minor_m: minor,
    };
    if !datum.valid() {
        return Err(GeoReadError::Malformed(
            "datum semi-axes must be positive with semi-minor <= semi-major",
        ));
    }
    Ok(datum)
}

/// The geographic CS a raster names: EPSG:4326 or user-defined axes.
fn geographic_datum(keys: &GeoKeyDirectory) -> Result<Datum, GeoReadError> {
    match keys.get_short(KEY_GEOG_TYPE) {
        Some(EPSG_WGS84_GEOGRAPHIC) => Ok(Datum::wgs84()),
        Some(USER_DEFINED) | None => user_defined_datum(keys),
        Some(_) => Err(GeoReadError::Malformed(
            "unsupported geographic CS (expected EPSG:4326 or user-defined axes)",
        )),
    }
}

fn require_degrees(keys: &GeoKeyDirectory) -> Result<(), GeoReadError> {
    match keys.get_short(KEY_GEOG_ANGULAR_UNITS) {
        None | Some(ANGULAR_UNITS_DEGREE) => Ok(()),
        Some(_) => Err(GeoReadError::Malformed(
            "geographic angular units must be degrees",
        )),
    }
}

fn read_geographic_crs(keys: &GeoKeyDirectory) -> Result<SourceCrs, GeoReadError> {
    require_degrees(keys)?;
    Ok(SourceCrs {
        datum: geographic_datum(keys)?,
        projection: RasterProjection::Geographic,
        false_origin: [0.0, 0.0],
        geographic: true,
    })
}

fn read_projected_crs(keys: &GeoKeyDirectory) -> Result<SourceCrs, GeoReadError> {
    match keys.get_short(KEY_PROJECTED_CS_TYPE) {
        Some(code @ (32601..=32660 | 32701..=32760)) => {
            if keys
                .get_short(KEY_PROJ_LINEAR_UNITS)
                .is_some_and(|units| units != LINEAR_UNITS_METRE)
            {
                return Err(GeoReadError::Malformed("UTM linear units must be metres"));
            }
            let zone = f64::from(code % 100);
            Ok(SourceCrs {
                datum: Datum::wgs84(),
                projection: RasterProjection::TransverseMercator {
                    latitude_deg: 0.0,
                    longitude_deg: zone * 6.0 - 183.0,
                    scale: UTM_SCALE,
                },
                false_origin: [
                    UTM_FALSE_EASTING_M,
                    if code >= 32701 {
                        UTM_SOUTH_FALSE_NORTHING_M
                    } else {
                        0.0
                    },
                ],
                geographic: false,
            })
        }
        Some(USER_DEFINED) | None => read_user_defined_projection(keys),
        Some(_) => Err(GeoReadError::Malformed(
            "unsupported projected CS (expected WGS84 UTM EPSG:326xx/327xx or user-defined)",
        )),
    }
}

fn read_user_defined_projection(keys: &GeoKeyDirectory) -> Result<SourceCrs, GeoReadError> {
    if keys.get_short(KEY_PROJ_LINEAR_UNITS) != Some(LINEAR_UNITS_METRE)
        || keys.get_short(KEY_GEOG_ANGULAR_UNITS) != Some(ANGULAR_UNITS_DEGREE)
    {
        return Err(GeoReadError::Malformed(
            "projection requires projected metres and geographic degrees",
        ));
    }
    let datum = geographic_datum(keys)?;
    let required = |id| required_key(keys, id);
    let transform = keys.get_short(KEY_PROJ_COORD_TRANS);
    if transform != Some(COORD_TRANS_TRANSVERSE_MERCATOR) && !datum.is_sphere() {
        return Err(GeoReadError::Malformed(
            "polar stereographic, equirectangular and orthographic sources require a spherical datum",
        ));
    }
    let projection = match transform {
        Some(COORD_TRANS_TRANSVERSE_MERCATOR) => {
            let scale = required(KEY_PROJ_SCALE_AT_NAT_ORIGIN)?;
            let latitude_deg = required(KEY_PROJ_NAT_ORIGIN_LAT)?;
            if scale <= 0.0 || latitude_deg.abs() >= 90.0 {
                return Err(GeoReadError::Malformed(
                    "invalid transverse Mercator scale or origin",
                ));
            }
            RasterProjection::TransverseMercator {
                latitude_deg,
                longitude_deg: required(KEY_PROJ_NAT_ORIGIN_LONG)?,
                scale,
            }
        }
        Some(15) => {
            let latitude = required(KEY_PROJ_NAT_ORIGIN_LAT)?;
            if latitude.abs() != 90.0 {
                return Err(GeoReadError::Malformed(
                    "polar stereographic requires a polar origin",
                ));
            }
            let scale = required(KEY_PROJ_SCALE_AT_NAT_ORIGIN)?;
            if scale <= 0.0 {
                return Err(GeoReadError::Malformed("polar scale must be positive"));
            }
            RasterProjection::PolarStereographic {
                north: latitude > 0.0,
                longitude_deg: required(KEY_PROJ_STRAIGHT_VERT_POLE_LONG)?,
                scale,
            }
        }
        Some(COORD_TRANS_EQUIRECTANGULAR) => {
            let parallel_deg = required(KEY_PROJ_STD_PARALLEL1)?;
            let latitude_deg = required(KEY_PROJ_CENTER_LAT)?;
            if parallel_deg.abs() >= 90.0 || latitude_deg.abs() > 90.0 {
                return Err(GeoReadError::Malformed(
                    "invalid equirectangular standard parallel or origin",
                ));
            }
            RasterProjection::Equirectangular {
                parallel_deg,
                latitude_deg,
                longitude_deg: required(KEY_PROJ_CENTER_LONG)?,
            }
        }
        Some(COORD_TRANS_ORTHOGRAPHIC) => {
            let latitude_deg = required(KEY_PROJ_CENTER_LAT)?;
            if latitude_deg.abs() > 90.0 {
                return Err(GeoReadError::Malformed("invalid orthographic origin"));
            }
            RasterProjection::Orthographic {
                latitude_deg,
                longitude_deg: required(KEY_PROJ_CENTER_LONG)?,
            }
        }
        _ => {
            return Err(GeoReadError::Malformed("unsupported raster projection"));
        }
    };
    Ok(SourceCrs {
        datum,
        projection,
        false_origin: [
            finite_key(keys, KEY_PROJ_FALSE_EASTING).unwrap_or(0.0),
            finite_key(keys, KEY_PROJ_FALSE_NORTHING).unwrap_or(0.0),
        ],
        geographic: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn orthographic_roundtrip_preserves_regional_tangent_coordinates() {
        let radius = 1_737_400.0;
        let raster = SourceRaster {
            datum: Datum::sphere(radius),
            pixel_size: [1.0, 1.0],
            origin: [0.0, 0.0],
            false_origin: [0.0, 0.0],
            projection: RasterProjection::Orthographic {
                latitude_deg: -84.72672255,
                longitude_deg: 29.14428685,
            },
        };
        let [lat, lon] =
            orthographic_geographic_offset(radius, -84.72672255, 29.14428685, 30_000.0, 30_000.0)
                .unwrap();
        let [x, row] = raster.pixel_at(lat, lon);
        assert!((x - 30_000.0).abs() < 1e-7);
        assert!((row + 30_000.0).abs() < 1e-7);
        let [lat, lon] =
            orthographic_geographic_offset(radius, 0.0, 0.0, radius / 2.0, 0.0).unwrap();
        assert!(lat.abs() < 1e-10 && (lon - 30.0).abs() < 1e-10);
        assert!(orthographic_geographic_offset(radius, 0.0, 0.0, radius, 1.0).is_none());
    }

    #[test]
    fn orthographic_geotiff_tags_roundtrip_projection() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        {
            let mut encoder = tiff::encoder::TiffEncoder::new(&mut bytes).unwrap();
            let mut image = encoder
                .new_image::<tiff::encoder::colortype::Gray64Float>(2, 2)
                .unwrap();
            let geo = GeoTransform::centred_square(20_000.0, 2, 1_737_400.0, -84.7, 29.1)
                .with_projection(LocalProjection::Orthographic)
                .with_frame(GeoFrame::MoonMe);
            write_geo_tags(image.encoder(), &geo, "Moon 2000").unwrap();
            image.write_data(&[0.0; 4]).unwrap();
        }
        let mut decoder =
            tiff::decoder::Decoder::new(std::io::Cursor::new(bytes.into_inner())).unwrap();
        let transform = read_geo_tags(&mut decoder).unwrap();
        assert_eq!(transform.projection, Some(LocalProjection::Orthographic));
        assert_eq!(transform.frame, Some(GeoFrame::MoonMe));
        let raster = read_source_raster(&mut decoder).unwrap().unwrap();
        assert!(matches!(
            raster.projection,
            RasterProjection::Orthographic { .. }
        ));
        let [x, y] = raster.pixel_at(-84.7, 29.1);
        assert!((x - 0.5).abs() < 1e-10 && (y - 0.5).abs() < 1e-10);
    }
    #[test]
    fn projected_reader_roundtrips_nodes_and_rejects_matrix_transforms() {
        for matrix in [false, true] {
            let mut bytes = std::io::Cursor::new(Vec::new());
            {
                let mut encoder = tiff::encoder::TiffEncoder::new(&mut bytes).unwrap();
                let mut image = encoder
                    .new_image::<tiff::encoder::colortype::Gray64Float>(2, 2)
                    .unwrap();
                write_geo_tags(
                    image.encoder(),
                    &GeoTransform::centred_square(4.0, 2, 3_000_000.0, 10.0, 20.0),
                    "Test sphere",
                )
                .unwrap();
                if matrix {
                    image
                        .encoder()
                        .write_tag(Tag::Unknown(34264), &[1.0f64; 16][..])
                        .unwrap();
                }
                image.write_data(&[1.0f64; 4]).unwrap();
            }
            bytes.set_position(0);
            let mut decoder = tiff::decoder::Decoder::new(bytes).unwrap();
            if matrix {
                assert!(
                    read_source_raster(&mut decoder)
                        .unwrap_err()
                        .to_string()
                        .contains("matrix")
                );
            } else {
                assert_eq!(
                    read_source_raster(&mut decoder)
                        .unwrap()
                        .unwrap()
                        .pixel_at(10.0, 20.0),
                    [0.5, 0.5]
                );
            }
        }
    }
    #[test]
    fn polar_hemispheres_longitudes_and_offsets_are_general() {
        for north in [false, true] {
            let raster = SourceRaster {
                datum: Datum::sphere(3_000_000.0),
                pixel_size: [2.0, 3.0],
                origin: [0.0, 0.0],
                false_origin: [10.0, 20.0],
                projection: RasterProjection::PolarStereographic {
                    north,
                    longitude_deg: 70.0,
                    scale: 0.9,
                },
            };
            let pole = if north { 90.0 } else { -90.0 };
            assert_eq!(raster.pixel_at(pole, 70.0), [5.0, -20.0 / 3.0]);
            let [lat, lon] = equirectangular_geographic_offset(
                raster.datum.semi_major_m,
                if north { 85.0 } else { -85.0 },
                70.0,
                20.0,
                30.0,
            );
            assert!(lat.is_finite() && lon.is_finite());
            let [x, y] = raster.pixel_at(lat, lon);
            assert!(x.is_finite() && y.is_finite());
        }
    }

    /// Write a single-sample GeoTIFF carrying the given GeoKeys, scale and tiepoint.
    fn source_tiff(keys: GeoKeyDirectory, scale: [f64; 2], tie: [f64; 2]) -> Vec<u8> {
        let mut bytes = std::io::Cursor::new(Vec::new());
        {
            let mut encoder = tiff::encoder::TiffEncoder::new(&mut bytes).unwrap();
            let mut image = encoder
                .new_image::<tiff::encoder::colortype::Gray32Float>(2, 2)
                .unwrap();
            let (directory, doubles, ascii) = keys.serialize().unwrap();
            let dir = image.encoder();
            dir.write_tag(
                Tag::Unknown(TAG_MODEL_PIXEL_SCALE),
                &[scale[0], scale[1], 0.0][..],
            )
            .unwrap();
            dir.write_tag(
                Tag::Unknown(TAG_MODEL_TIEPOINT),
                &[0.0, 0.0, 0.0, tie[0], tie[1], 0.0][..],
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
            image.write_data(&[0.0f32; 4]).unwrap();
        }
        bytes.into_inner()
    }

    fn read(bytes: Vec<u8>) -> Result<Option<SourceRaster>, GeoReadError> {
        let mut decoder = tiff::decoder::Decoder::new(std::io::Cursor::new(bytes)).unwrap();
        read_source_raster(&mut decoder)
    }

    /// Meridian arc length on WGS84 by direct quadrature of the meridional
    /// radius of curvature, independent of the Krüger series.
    fn wgs84_meridian_arc(latitude_deg: f64) -> f64 {
        let datum = Datum::wgs84();
        let e2 = datum.flattening() * (2.0 - datum.flattening());
        let steps = 20_000;
        let h = latitude_deg.to_radians() / steps as f64;
        let m =
            |phi: f64| datum.semi_major_m * (1.0 - e2) / (1.0 - e2 * phi.sin().powi(2)).powf(1.5);
        let mut sum = m(0.0) + m(steps as f64 * h);
        for i in 1..steps {
            sum += m(i as f64 * h) * if i % 2 == 1 { 4.0 } else { 2.0 };
        }
        sum * h / 3.0
    }

    #[test]
    fn utm_epsg_source_places_wgs84_points() {
        // Sentinel-2 tiles over Serbia: UTM 34N, area-registered 10 m pixels.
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
        let northing = 0.9996 * wgs84_meridian_arc(45.0);
        let raster = read(source_tiff(keys, [10.0, 10.0], [499_995.0, northing + 5.0]))
            .unwrap()
            .unwrap();
        assert_eq!(raster.datum, Datum::wgs84());
        // The central meridian of zone 34 is 21°E; sample (0,0) is centred on
        // (500000 E, k0·M(45°) N), so 45°N 21°E is exactly pixel (0,0).
        let [x, y] = raster.pixel_at(45.0, 21.0);
        assert!(x.abs() < 1e-4 && y.abs() < 1e-4, "{x} {y}");
        // East of the meridian maps to +x and stays near the parallel.
        let [x, y] = raster.pixel_at(45.0, 21.01);
        assert!((x - 78.8).abs() < 0.5 && y.abs() < 0.2, "{x} {y}");
        // South zones carry the 10 000 km false northing.
        let mut south = GeoKeyDirectory::new();
        south.set(KEY_GT_MODEL_TYPE, GeoKeyValue::Short(MODEL_TYPE_PROJECTED));
        south.set(KEY_PROJECTED_CS_TYPE, GeoKeyValue::Short(32734));
        let raster = read(source_tiff(south, [10.0, 10.0], [0.0, 0.0]))
            .unwrap()
            .unwrap();
        assert_eq!(raster.false_origin, [500_000.0, 10_000_000.0]);
    }

    #[test]
    fn transverse_mercator_reduces_to_the_exact_sphere() {
        let radius = 6_371_000.0;
        let raster = SourceRaster {
            datum: Datum::sphere(radius),
            pixel_size: [1.0, 1.0],
            origin: [0.0, 0.0],
            false_origin: [0.0, 0.0],
            projection: RasterProjection::TransverseMercator {
                latitude_deg: 10.0,
                longitude_deg: 20.0,
                scale: 1.0,
            },
        };
        let (lat, lon) = (44.8_f64.to_radians(), 3.0_f64.to_radians());
        let x = radius * (lat.cos() * lon.sin()).atanh();
        let y = radius * (lat.tan().atan2(lon.cos()) - 10.0_f64.to_radians());
        let [px, py] = raster.pixel_at(44.8, 23.0);
        assert!((px - x).abs() < 1e-6 && (py + y).abs() < 1e-6, "{px} {py}");
    }

    #[test]
    fn epsg_4326_geographic_source_uses_degree_pixels() {
        // Copernicus DEM GLO-30: EPSG:4326, one arc-second postings.
        let arcsec = 1.0 / 3600.0;
        let mut keys = GeoKeyDirectory::new();
        keys.set(KEY_GT_MODEL_TYPE, GeoKeyValue::Short(MODEL_TYPE_GEOGRAPHIC));
        keys.set(
            KEY_GT_RASTER_TYPE,
            GeoKeyValue::Short(RASTER_TYPE_PIXEL_IS_POINT),
        );
        keys.set(KEY_GEOG_TYPE, GeoKeyValue::Short(EPSG_WGS84_GEOGRAPHIC));
        let raster = read(source_tiff(keys, [arcsec, arcsec], [20.0, 46.0]))
            .unwrap()
            .unwrap();
        assert_eq!(raster.projection, RasterProjection::Geographic);
        let [x, y] = raster.pixel_at(45.5, 20.25);
        assert!(
            (x - 900.0).abs() < 1e-6 && (y - 1800.0).abs() < 1e-6,
            "{x} {y}"
        );
        // A point west of the tile lands outside it, not wrapped onto it.
        assert!(raster.pixel_at(45.5, 19.9)[0] > 1_000_000.0);
    }

    #[test]
    fn unsupported_earth_crs_and_ellipsoidal_planetary_projections_are_errors() {
        let mut nad27 = GeoKeyDirectory::new();
        nad27.set(KEY_GT_MODEL_TYPE, GeoKeyValue::Short(MODEL_TYPE_GEOGRAPHIC));
        nad27.set(KEY_GEOG_TYPE, GeoKeyValue::Short(4267));
        assert!(read(source_tiff(nad27, [0.1, 0.1], [0.0, 0.0])).is_err());

        let mut web_mercator = GeoKeyDirectory::new();
        web_mercator.set(KEY_GT_MODEL_TYPE, GeoKeyValue::Short(MODEL_TYPE_PROJECTED));
        web_mercator.set(KEY_PROJECTED_CS_TYPE, GeoKeyValue::Short(3857));
        assert!(read(source_tiff(web_mercator, [1.0, 1.0], [0.0, 0.0])).is_err());

        let mut ellipsoidal_ortho = GeoKeyDirectory::new();
        ellipsoidal_ortho.set(KEY_GT_MODEL_TYPE, GeoKeyValue::Short(MODEL_TYPE_PROJECTED));
        ellipsoidal_ortho.set(KEY_PROJECTED_CS_TYPE, GeoKeyValue::Short(USER_DEFINED));
        ellipsoidal_ortho.set(
            KEY_PROJ_LINEAR_UNITS,
            GeoKeyValue::Short(LINEAR_UNITS_METRE),
        );
        ellipsoidal_ortho.set(
            KEY_GEOG_ANGULAR_UNITS,
            GeoKeyValue::Short(ANGULAR_UNITS_DEGREE),
        );
        ellipsoidal_ortho.set(KEY_GEOG_TYPE, GeoKeyValue::Short(EPSG_WGS84_GEOGRAPHIC));
        ellipsoidal_ortho.set(
            KEY_PROJ_COORD_TRANS,
            GeoKeyValue::Short(COORD_TRANS_ORTHOGRAPHIC),
        );
        ellipsoidal_ortho.set(KEY_PROJ_CENTER_LAT, GeoKeyValue::Double(vec![45.0]));
        ellipsoidal_ortho.set(KEY_PROJ_CENTER_LONG, GeoKeyValue::Double(vec![20.0]));
        let error = read(source_tiff(ellipsoidal_ortho, [1.0, 1.0], [0.0, 0.0])).unwrap_err();
        assert!(error.to_string().contains("spherical datum"), "{error}");
    }
}
