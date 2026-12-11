//! Mask-aware raster reprojection onto a body-sphere crop, independent of a
//! named site.
//!
//! The source raster may be spherical (planetary products) or on the WGS84
//! ellipsoid (Earth products). The output crop is always written on the
//! simulation body's sphere: a spherical source keeps its own sphere, and an
//! ellipsoidal source takes the sphere of the body its declared frame names.
//! Body latitude/longitude are the source datum's geodetic coordinates.

use crate::process::ProcessControl;
use lunco_assets_datasets::ProcessConfig;
use lunco_geotiff::{GeoFrame, LocalProjection, SourceRaster};

pub(crate) struct SampledRaster {
    pub samples: Vec<f64>,
    pub resolution: usize,
    pub span_m: f64,
    pub spacing_m: f64,
    pub center_lat: f64,
    pub center_lon: f64,
    pub radius_m: f64,
    pub projection: LocalProjection,
    pub frame: Option<GeoFrame>,
}

/// The body frame a recipe declares. A typo fails loudly: writing nothing
/// would silently downgrade a known frame to unknown.
pub(crate) fn declared_frame(config: &ProcessConfig) -> std::io::Result<Option<GeoFrame>> {
    config
        .frame
        .as_deref()
        .map(|name| {
            GeoFrame::parse(name).ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    format!(
                        "unknown `frame` \"{name}\" (expected one of {:?})",
                        GeoFrame::TOKENS
                    ),
                )
            })
        })
        .transpose()
}

/// Radius of the sphere the output crop is written on.
fn output_radius(geo: &SourceRaster, frame: Option<GeoFrame>) -> std::io::Result<f64> {
    if geo.datum.is_sphere() {
        return Ok(geo.datum.semi_major_m);
    }
    let wgs84 = lunco_geotiff::Datum::wgs84();
    let is_wgs84 = (geo.datum.semi_major_m - wgs84.semi_major_m).abs() < 1e-3
        && (geo.datum.semi_minor_m - wgs84.semi_minor_m).abs() < 1e-3;
    match frame {
        Some(GeoFrame::Wgs84) if is_wgs84 => Ok(GeoFrame::Wgs84.body_radius_m()),
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "an ellipsoidal source must be WGS84 and its recipe must declare frame = \"WGS84\"",
        )),
    }
}

struct OutputGrid {
    lat: f64,
    lon: f64,
    span: f64,
    resolution: usize,
    spacing: f64,
    shift: f64,
    projection: LocalProjection,
    radius: f64,
    frame: Option<GeoFrame>,
}

impl OutputGrid {
    fn new(geo: &SourceRaster, config: &ProcessConfig, nodes: bool) -> std::io::Result<Self> {
        let frame = declared_frame(config)?;
        let radius = output_radius(geo, frame)?;
        let invalid = || {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid projected crop window",
            )
        };
        let lat = config.center_lat.ok_or_else(invalid)?;
        let lon = config.center_lon.ok_or_else(invalid)?;
        let span = config.window_m.ok_or_else(invalid)?;
        let [w, h] = config.target_resolution.ok_or_else(invalid)?;
        if !lat.is_finite()
            || lat.abs() > 90.0
            || !lon.is_finite()
            || !span.is_finite()
            || span <= 0.0
            || w != h
            || !(2..=16385).contains(&w)
            || !radius.is_finite()
            || radius <= 0.0
        {
            return Err(invalid());
        }
        let projection = match config.parameters.get("output_projection") {
            None => LocalProjection::Equirectangular,
            Some(toml::Value::String(value)) if value == "equirectangular" => {
                LocalProjection::Equirectangular
            }
            Some(toml::Value::String(value)) if value == "orthographic" => {
                LocalProjection::Orthographic
            }
            _ => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "output_projection must be 'equirectangular' or 'orthographic'",
                ));
            }
        };
        if projection == LocalProjection::Equirectangular
            && lat.abs() + (span / (2.0 * radius)).to_degrees() >= 90.0
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "crop-centred equirectangular output cannot cross a pole",
            ));
        }
        if projection == LocalProjection::Orthographic
            && span * std::f64::consts::FRAC_1_SQRT_2 >= radius
        {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "orthographic crop extends beyond the tangent hemisphere",
            ));
        }
        Ok(Self {
            lat,
            lon,
            span,
            resolution: w as usize,
            spacing: span / if nodes { (w - 1) as f64 } else { w as f64 },
            shift: if nodes { 0.0 } else { 0.5 },
            projection,
            radius,
            frame,
        })
    }

    fn source_pixel(
        &self,
        geo: &SourceRaster,
        col: usize,
        row: usize,
    ) -> std::io::Result<[f64; 2]> {
        let east = -self.span / 2.0 + (col as f64 + self.shift) * self.spacing;
        let north = self.span / 2.0 - (row as f64 + self.shift) * self.spacing;
        let [latitude, longitude] = match self.projection {
            LocalProjection::Equirectangular => lunco_geotiff::equirectangular_geographic_offset(
                self.radius,
                self.lat,
                self.lon,
                east,
                north,
            ),
            LocalProjection::Orthographic => lunco_geotiff::orthographic_geographic_offset(
                self.radius,
                self.lat,
                self.lon,
                east,
                north,
            )
            .ok_or_else(|| {
                std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "invalid orthographic crop coordinate",
                )
            })?,
        };
        Ok(geo.pixel_at(latitude, longitude))
    }
}

/// Source-pixel bounds needed for a projected output, including the bilinear
/// neighbour at each sample. The output lattice, not just its corners, is
/// examined because a projection can curve the footprint.
pub(crate) fn source_window(
    geo: &SourceRaster,
    width: u32,
    height: u32,
    config: &ProcessConfig,
    nodes: bool,
    control: &ProcessControl,
) -> std::io::Result<(u32, u32, u32, u32)> {
    let invalid = || {
        std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "invalid projected crop window",
        )
    };
    let grid = OutputGrid::new(geo, config, nodes)?;
    if width == 0 || height == 0 {
        return Err(invalid());
    }
    let (mut min_x, mut min_y) = (f64::INFINITY, f64::INFINITY);
    let (mut max_x, mut max_y) = (f64::NEG_INFINITY, f64::NEG_INFINITY);
    for row in 0..grid.resolution {
        control.check()?;
        for col in 0..grid.resolution {
            let [x, y] = grid.source_pixel(geo, col, row)?;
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
        return Err(invalid());
    }
    let x = min_x.floor() as u32;
    let y = min_y.floor() as u32;
    let end_x = ((max_x.floor() as u32).saturating_add(2)).min(width);
    let end_y = ((max_y.floor() as u32).saturating_add(2)).min(height);
    Ok((x, y, end_x - x, end_y - y))
}

pub(crate) fn sample(
    geo: &SourceRaster,
    samples: &[f64],
    width: usize,
    height: usize,
    config: &ProcessConfig,
    nodes: bool,
    control: &ProcessControl,
) -> std::io::Result<SampledRaster> {
    let grid = OutputGrid::new(geo, config, nodes)?;
    if width == 0 || height == 0 || samples.len() != width.saturating_mul(height) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "projected raster dimensions do not match samples",
        ));
    }
    let n = grid.resolution;
    let mut out = Vec::with_capacity(n * n);
    for row in 0..n {
        control.check()?;
        for col in 0..n {
            let [x, y] = grid.source_pixel(geo, col, row)?;
            if !x.is_finite()
                || !y.is_finite()
                || x < 0.0
                || y < 0.0
                || x > (width - 1) as f64
                || y > (height - 1) as f64
            {
                out.push(f64::NAN);
                continue;
            }
            let x0 = x.floor() as usize;
            let y0 = y.floor() as usize;
            let x1 = (x0 + 1).min(width - 1);
            let y1 = (y0 + 1).min(height - 1);
            let tx = x - x0 as f64;
            let ty = y - y0 as f64;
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
            out.push(if weight > 1e-12 {
                sum / weight
            } else {
                f64::NAN
            });
        }
    }
    Ok(SampledRaster {
        samples: out,
        resolution: n,
        span_m: grid.span,
        spacing_m: grid.spacing,
        center_lat: grid.lat,
        center_lon: grid.lon,
        radius_m: grid.radius,
        projection: grid.projection,
        frame: grid.frame,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use lunco_geotiff::RasterProjection;

    #[test]
    fn projected_window_matches_full_raster_including_clipped_coverage() {
        let geo = SourceRaster {
            datum: lunco_geotiff::Datum::sphere(1_737_400.0),
            pixel_size: [1.0, 1.0],
            origin: [-100.0, 100.0],
            false_origin: [0.0, 0.0],
            projection: RasterProjection::Equirectangular {
                parallel_deg: 0.0,
                latitude_deg: 0.0,
                longitude_deg: 0.0,
            },
        };
        let mut source: Vec<f64> = (0..201 * 201).map(|v| v as f64).collect();
        source[100 * 201 + 100] = f64::NAN;
        let control = ProcessControl::unrestricted();
        for (longitude, nodes) in [(0.0, true), (0.003, true), (0.0, false), (0.003, false)] {
            let config: ProcessConfig = toml::from_str(&format!(
                "kind = 'dem'\noutput = 'site'\ncenter_lat = 0.0\ncenter_lon = {longitude}\nwindow_m = 40.0\ntarget_resolution = [11, 11]\n"
            )).unwrap();
            let full = sample(&geo, &source, 201, 201, &config, nodes, &control).unwrap();
            let (x, y, w, h) = source_window(&geo, 201, 201, &config, nodes, &control).unwrap();
            let mut window = Vec::new();
            for row in y..y + h {
                window.extend_from_slice(
                    &source[(row * 201 + x) as usize..(row * 201 + x + w) as usize],
                );
            }
            let mut shifted = geo;
            shifted.origin[0] += x as f64;
            shifted.origin[1] -= y as f64;
            let cropped = sample(
                &shifted, &window, w as usize, h as usize, &config, nodes, &control,
            )
            .unwrap();
            for (a, b) in full.samples.iter().zip(cropped.samples) {
                assert!(
                    (a.is_nan() && b.is_nan()) || (a - b).abs() < 1e-8,
                    "{a} != {b}"
                );
            }
        }
        let outside: ProcessConfig = toml::from_str(
            "kind = 'dem'\noutput = 'site'\ncenter_lat = 0.0\ncenter_lon = 1.0\nwindow_m = 40.0\ntarget_resolution = [11, 11]\n"
        ).unwrap();
        assert!(source_window(&geo, 201, 201, &outside, true, &control).is_err());
    }

    #[test]
    fn orthographic_crop_can_cross_pole_and_rejects_unknown_projection() {
        let geo = SourceRaster {
            datum: lunco_geotiff::Datum::sphere(1_737_400.0),
            pixel_size: [20.0, 20.0],
            origin: [-100_000.0, 100_000.0],
            false_origin: [0.0, 0.0],
            projection: RasterProjection::PolarStereographic {
                north: false,
                longitude_deg: 0.0,
                scale: 1.0,
            },
        };
        let mut config: ProcessConfig = toml::from_str(
            "kind = 'dem'\noutput = 'site'\ncenter_lat = -89.9\ncenter_lon = 0.0\nwindow_m = 20000.0\ntarget_resolution = [101, 101]\n"
        ).unwrap();
        assert!(OutputGrid::new(&geo, &config, true).is_err());
        config
            .parameters
            .insert("output_projection".into(), "orthographic".into());
        let grid = OutputGrid::new(&geo, &config, true).unwrap();
        let [x, y] = grid.source_pixel(&geo, 50, 50).unwrap();
        assert!(x.is_finite() && y.is_finite());
        assert!(
            source_window(
                &geo,
                10_001,
                10_001,
                &config,
                true,
                &ProcessControl::unrestricted()
            )
            .is_ok()
        );
        config
            .parameters
            .insert("output_projection".into(), "unknown".into());
        assert!(OutputGrid::new(&geo, &config, true).is_err());
    }

    #[test]
    fn wgs84_utm_source_crops_onto_the_earth_sphere() {
        // A 10 m UTM 34N lattice whose sample value is its column index.
        let geo = SourceRaster {
            datum: lunco_geotiff::Datum::wgs84(),
            pixel_size: [10.0, 10.0],
            origin: [439_000.0, 4_963_000.0],
            false_origin: [500_000.0, 0.0],
            projection: RasterProjection::TransverseMercator {
                latitude_deg: 0.0,
                longitude_deg: 21.0,
                scale: 0.9996,
            },
        };
        let (width, height) = (400usize, 400usize);
        let source: Vec<f64> = (0..width * height).map(|i| (i % width) as f64).collect();
        let [center_x, center_y] = geo.pixel_at(44.8, 20.25);
        assert!((30.0..370.0).contains(&center_x), "{center_x}");
        assert!((30.0..370.0).contains(&center_y), "{center_y}");
        let recipe = "kind = 'dem'\noutput = 'site'\ncenter_lat = 44.8\ncenter_lon = 20.25\nwindow_m = 400.0\ntarget_resolution = [41, 41]\n";
        let control = ProcessControl::unrestricted();

        let undeclared: ProcessConfig = toml::from_str(recipe).unwrap();
        let error = sample(&geo, &source, width, height, &undeclared, true, &control)
            .err()
            .unwrap();
        assert!(error.to_string().contains("WGS84"), "{error}");
        let lunar: ProcessConfig = toml::from_str(&format!("{recipe}frame = 'MOON_ME'\n")).unwrap();
        assert!(sample(&geo, &source, width, height, &lunar, true, &control).is_err());

        let earth: ProcessConfig = toml::from_str(&format!("{recipe}frame = 'WGS84'\n")).unwrap();
        let sampled = sample(&geo, &source, width, height, &earth, true, &control).unwrap();
        assert_eq!(sampled.frame, Some(GeoFrame::Wgs84));
        assert_eq!(sampled.radius_m, lunco_celestial_data::EARTH_MEAN_RADIUS_M);
        // The crop centre samples the source at the centre's UTM position.
        let centre = sampled.samples[20 * 41 + 20];
        assert!((centre - center_x).abs() < 1e-6, "{centre} vs {center_x}");
        // 10 m east of the centre is one source column east (to the sphere/
        // ellipsoid scale difference, well under a pixel at field scale).
        let east = sampled.samples[20 * 41 + 21];
        assert!((east - centre - 1.0).abs() < 0.01, "{east} {centre}");
    }
}
