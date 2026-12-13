//! Averages of a remote GeoTIFF over polygons, handed to scripts as `raster.zones` events.
//!
//! `SampleRaster` reads only the byte ranges it needs from a Cloud-Optimized GeoTIFF on an
//! allow-listed host and reports, per polygon, the mean raw sample and how many of its pixels
//! were seen. A second classification raster can mark pixels as unseen (cloud, shadow).
//!
//! Polygons are in the raster's own model coordinates. What the values mean, which dates to
//! ask for and how to fill unseen areas are decided by the script.

use std::collections::HashMap;
use std::io::{self, Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use lunco_geotiff::{decode_gray_window_f64, read_geo_tags};

/// One HTTP request fetches at least this many bytes.
const BLOCK: u64 = 256 * 1024;
/// Largest pixel window decoded for one request.
const MAX_WINDOW_PIXELS: u64 = 16 * 1024 * 1024;
/// Largest number of polygons and of polygon vertices in one request.
const MAX_ZONES: usize = 20_000;
const MAX_VERTICES: usize = 400_000;

/// A polygon: its outer ring and any holes, each a list of `[x, y]` model coordinates.
pub(crate) type Zone = Vec<Vec<[f64; 2]>>;

/// What one polygon saw.
#[derive(Debug, Default, Clone, Copy, PartialEq)]
pub(crate) struct ZoneStats {
    /// Mean of the seen pixels; 0 when none was seen.
    pub mean: f64,
    /// Pixels with a sample that no mask rejected.
    pub seen: u64,
    /// Pixel centres inside the polygon, including those outside the raster.
    pub pixels: u64,
}

pub(crate) fn parse_zones(json: &str) -> Result<Vec<Zone>, String> {
    let zones: Vec<Zone> = serde_json::from_str(json).map_err(|error| format!("zones: {error}"))?;
    if zones.is_empty() || zones.len() > MAX_ZONES {
        return Err(format!("zones: give 1 to {MAX_ZONES} polygons"));
    }
    let mut vertices = 0;
    for ring in zones.iter().flatten() {
        if ring.len() < 3 {
            return Err("zones: a ring needs at least 3 points".to_owned());
        }
        if ring.iter().flatten().any(|value| !value.is_finite()) {
            return Err("zones: coordinates must be finite".to_owned());
        }
        vertices += ring.len();
    }
    if vertices > MAX_VERTICES {
        return Err(format!("zones: at most {MAX_VERTICES} points"));
    }
    Ok(zones)
}

/// A north-up grid of pixel centres: `(x0 + column * step, y0 - row * step)`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Grid {
    pub x0: f64,
    pub y0: f64,
    pub step: f64,
}

/// A decoded part of a raster. Unseen samples are `NaN`.
pub(crate) struct Window {
    pub grid: Grid,
    pub column: i64,
    pub row: i64,
    pub width: i64,
    pub height: i64,
    pub samples: Vec<f64>,
}

impl Window {
    fn at(&self, column: i64, row: i64) -> Option<f64> {
        let (c, r) = (column - self.column, row - self.row);
        if c < 0 || r < 0 || c >= self.width || r >= self.height {
            return None;
        }
        let value = self.samples[(r * self.width + c) as usize];
        value.is_finite().then_some(value)
    }

    /// The sample nearest to a model coordinate.
    fn nearest(&self, x: f64, y: f64) -> Option<f64> {
        let column = ((x - self.grid.x0) / self.grid.step).round() as i64;
        let row = ((self.grid.y0 - y) / self.grid.step).round() as i64;
        self.at(column, row)
    }
}

/// Calls `inside` for every pixel centre of `grid` inside the polygon (even-odd, so holes count).
fn for_pixels(zone: &Zone, grid: Grid, mut inside: impl FnMut(i64, i64)) {
    let ys = zone.iter().flatten().map(|point| point[1]);
    let top = ys.clone().fold(f64::NEG_INFINITY, f64::max);
    let bottom = ys.fold(f64::INFINITY, f64::min);
    let first = ((grid.y0 - top) / grid.step).ceil() as i64;
    let last = ((grid.y0 - bottom) / grid.step).floor() as i64;
    let mut crossings = Vec::new();
    for row in first..=last {
        let y = grid.y0 - row as f64 * grid.step;
        crossings.clear();
        for ring in zone {
            for (i, a) in ring.iter().enumerate() {
                let b = ring[(i + 1) % ring.len()];
                if (a[1] > y) != (b[1] > y) {
                    crossings.push(a[0] + (y - a[1]) / (b[1] - a[1]) * (b[0] - a[0]));
                }
            }
        }
        crossings.sort_by(f64::total_cmp);
        for span in crossings.chunks_exact(2) {
            let from = ((span[0] - grid.x0) / grid.step).ceil() as i64;
            let to = ((span[1] - grid.x0) / grid.step).ceil() as i64;
            for column in from..to {
                inside(column, row);
            }
        }
    }
}

pub(crate) fn zone_stats(
    zones: &[Zone],
    values: &Window,
    mask: Option<(&Window, &[f64])>,
) -> Vec<ZoneStats> {
    zones
        .iter()
        .map(|zone| {
            let mut stats = ZoneStats::default();
            let mut sum = 0.0;
            for_pixels(zone, values.grid, |column, row| {
                stats.pixels += 1;
                let Some(value) = values.at(column, row) else {
                    return;
                };
                if let Some((classes, skip)) = mask {
                    let x = values.grid.x0 + column as f64 * values.grid.step;
                    let y = values.grid.y0 - row as f64 * values.grid.step;
                    match classes.nearest(x, y) {
                        Some(class) if !skip.contains(&class) => {}
                        _ => return,
                    }
                }
                stats.seen += 1;
                sum += value;
            });
            if stats.seen > 0 {
                stats.mean = sum / stats.seen as f64;
            }
            stats
        })
        .collect()
}

// --- Byte ranges over HTTPS -------------------------------------------------

struct Remote {
    agent: ureq::Agent,
    url: String,
    length: u64,
    blocks: HashMap<u64, Vec<u8>>,
}

impl Remote {
    fn block(&mut self, index: u64) -> io::Result<&[u8]> {
        if !self.blocks.contains_key(&index) {
            let start = index * BLOCK;
            let mut reply = self
                .agent
                .get(&self.url)
                .header("Range", format!("bytes={start}-{}", start + BLOCK - 1))
                .call()
                .map_err(io::Error::other)?;
            // A server that ignores `Range` would send the whole file.
            if reply.status().as_u16() != 206 {
                return Err(io::Error::other("the server does not serve byte ranges"));
            }
            let total = reply
                .headers()
                .get("content-range")
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.rsplit('/').next())
                .and_then(|value| value.parse().ok())
                .ok_or_else(|| io::Error::other("the reply has no Content-Range length"))?;
            self.length = total;
            let mut bytes = Vec::new();
            reply
                .body_mut()
                .as_reader()
                .take(BLOCK)
                .read_to_end(&mut bytes)?;
            self.blocks.insert(index, bytes);
        }
        Ok(&self.blocks[&index])
    }
}

/// A seekable view of a remote file; clones share what was already fetched.
#[derive(Clone)]
struct RangeReader {
    remote: Arc<Mutex<Remote>>,
    position: u64,
}

impl RangeReader {
    fn open(url: &str) -> io::Result<Self> {
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            // A redirect could leave the allowed host.
            .max_redirects(0)
            .build()
            .into();
        let mut remote = Remote {
            agent,
            url: url.to_owned(),
            length: 0,
            blocks: HashMap::new(),
        };
        remote.block(0)?;
        Ok(Self {
            remote: Arc::new(Mutex::new(remote)),
            position: 0,
        })
    }
}

impl Read for RangeReader {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let mut remote = self
            .remote
            .lock()
            .map_err(|_| io::Error::other("range reader poisoned"))?;
        if self.position >= remote.length || buffer.is_empty() {
            return Ok(0);
        }
        let offset = (self.position % BLOCK) as usize;
        let block = remote.block(self.position / BLOCK)?;
        let available = block.get(offset..).unwrap_or_default();
        let count = available.len().min(buffer.len());
        if count == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buffer[..count].copy_from_slice(&available[..count]);
        self.position += count as u64;
        Ok(count)
    }
}

impl Seek for RangeReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let length = self
            .remote
            .lock()
            .map_err(|_| io::Error::other("range reader poisoned"))?
            .length;
        let target = match to {
            SeekFrom::Start(at) => Some(at),
            SeekFrom::End(offset) => length.checked_add_signed(offset),
            SeekFrom::Current(offset) => self.position.checked_add_signed(offset),
        };
        self.position = target.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.position)
    }
}

/// The part of a remote raster that covers the polygons.
fn read_window(url: &str, zones: &[Zone]) -> Result<Window, String> {
    let text = |error: &dyn std::fmt::Display| error.to_string();
    let reader = RangeReader::open(url).map_err(|e| text(&e))?;
    let mut decoder = tiff::decoder::Decoder::new(reader.clone()).map_err(|e| text(&e))?;
    let geo = read_geo_tags(&mut decoder).map_err(|e| text(&e))?;
    let (width, height) = decoder.dimensions().map_err(|e| text(&e))?;
    let grid = Grid {
        x0: geo.origin_x_m,
        y0: geo.origin_y_m,
        step: geo.pixel_size_m,
    };
    let points = zones.iter().flatten().flatten();
    let xs = points.clone().map(|point| point[0]);
    let ys = points.map(|point| point[1]);
    let west = xs.clone().fold(f64::INFINITY, f64::min);
    let east = xs.fold(f64::NEG_INFINITY, f64::max);
    let north = ys.clone().fold(f64::NEG_INFINITY, f64::max);
    let south = ys.fold(f64::INFINITY, f64::min);
    // One pixel of margin so that a coarser mask still finds its nearest sample.
    let clamp = |value: f64, limit: u32| (value as i64).clamp(0, i64::from(limit));
    let left = clamp(((west - grid.x0) / grid.step).floor() - 1.0, width);
    let right = clamp(((east - grid.x0) / grid.step).ceil() + 2.0, width);
    let top = clamp(((grid.y0 - north) / grid.step).floor() - 1.0, height);
    let bottom = clamp(((grid.y0 - south) / grid.step).ceil() + 2.0, height);
    let (columns, rows) = (right - left, bottom - top);
    if (columns * rows) as u64 > MAX_WINDOW_PIXELS {
        return Err("the polygons cover too large an area".to_owned());
    }
    let samples = if columns == 0 || rows == 0 {
        Vec::new()
    } else {
        decode_gray_window_f64(reader, left as u32, top as u32, columns as u32, rows as u32)
            .map_err(|e| text(&e))?
    };
    Ok(Window {
        grid,
        column: left,
        row: top,
        width: columns,
        height: rows,
        samples,
    })
}

/// Reads the raster (and the mask, if any) and averages each polygon.
pub(crate) fn sample(
    url: &str,
    zones: &[Zone],
    mask_url: &str,
    skip: &[f64],
) -> Result<Vec<ZoneStats>, String> {
    let values = read_window(url, zones)?;
    let mask = if mask_url.is_empty() {
        None
    } else {
        Some(read_window(mask_url, zones)?)
    };
    Ok(zone_stats(
        zones,
        &values,
        mask.as_ref().map(|mask| (mask, skip)),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn window(width: i64, height: i64, samples: Vec<f64>, x0: f64, y0: f64, step: f64) -> Window {
        Window {
            grid: Grid { x0, y0, step },
            column: 0,
            row: 0,
            width,
            height,
            samples,
        }
    }

    /// A square ring from (west, south) to (east, north).
    fn square(west: f64, south: f64, east: f64, north: f64) -> Vec<[f64; 2]> {
        vec![[west, south], [east, south], [east, north], [west, north]]
    }

    // 4 x 4 pixels, 10 m, centres at x = 5..35 and y = 35..5.
    fn ramp() -> Window {
        window(4, 4, (0..16).map(f64::from).collect(), 5.0, 35.0, 10.0)
    }

    #[test]
    fn averages_the_pixel_centres_inside_each_polygon() {
        let stats = zone_stats(
            &[
                vec![square(0.0, 20.0, 20.0, 40.0)],
                vec![square(20.0, 0.0, 40.0, 20.0)],
            ],
            &ramp(),
            None,
        );
        assert_eq!(
            stats[0],
            ZoneStats {
                mean: 2.5,
                seen: 4,
                pixels: 4
            }
        );
        assert_eq!(
            stats[1],
            ZoneStats {
                mean: 12.5,
                seen: 4,
                pixels: 4
            }
        );
    }

    #[test]
    fn a_hole_is_left_out() {
        let zone = vec![square(0.0, 0.0, 40.0, 40.0), square(10.0, 10.0, 30.0, 30.0)];
        let stats = zone_stats(&[zone], &ramp(), None);
        // The hole holds samples 5, 6, 9 and 10.
        assert_eq!(
            stats[0],
            ZoneStats {
                mean: 7.5,
                seen: 12,
                pixels: 12
            }
        );
    }

    #[test]
    fn pixels_outside_the_raster_or_without_a_sample_are_counted_but_not_seen() {
        let mut values = ramp();
        values.samples[0] = f64::NAN;
        let stats = zone_stats(&[vec![square(-20.0, 30.0, 20.0, 40.0)]], &values, None);
        assert_eq!(
            stats[0],
            ZoneStats {
                mean: 1.0,
                seen: 1,
                pixels: 4
            }
        );
    }

    #[test]
    fn a_coarser_mask_removes_its_classes() {
        // 20 m classes over the same ground: the north-west quarter is cloud (9).
        let classes = window(2, 2, vec![9.0, 4.0, 4.0, 4.0], 10.0, 30.0, 20.0);
        let zone = vec![square(0.0, 20.0, 40.0, 40.0)];
        let stats = zone_stats(&[zone], &ramp(), Some((&classes, &[9.0])));
        assert_eq!(
            stats[0],
            ZoneStats {
                mean: 4.5,
                seen: 4,
                pixels: 8
            }
        );
    }

    #[test]
    fn rejects_zones_it_cannot_average() {
        assert!(parse_zones("[]").is_err());
        assert!(parse_zones("[[[[0,0],[1,1]]]]").is_err());
        assert!(parse_zones("[[[[0,0],[1,0],[1,1]]]]").is_ok());
    }

    /// Network test against the public Sentinel-2 archive: `cargo test -- --ignored`.
    #[test]
    #[ignore = "needs the network"]
    fn samples_the_soil_king_field_from_the_public_archive() {
        let base = "https://sentinel-cogs.s3.us-west-2.amazonaws.com/sentinel-s2-l2a-cogs/34/T/DR/2026/8/S2B_34TDR_20260811_0_L2A";
        let zone = vec![square(407_300.0, 5_024_300.0, 407_500.0, 5_024_600.0)];
        let stats = sample(
            &format!("{base}/B04.tif"),
            &[zone],
            &format!("{base}/SCL.tif"),
            &[0.0, 1.0, 3.0, 8.0, 9.0, 10.0],
        )
        .expect("sample");
        println!("{:?}", stats[0]);
        assert_eq!(stats[0].pixels, 600);
        assert_eq!(stats[0].seen, 600);
    }
}
