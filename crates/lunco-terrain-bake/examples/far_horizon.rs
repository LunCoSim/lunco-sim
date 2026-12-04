//! Compute a site's far-field skyline from a registered local/regional DEM pair.
//!
//! Usage: far_horizon <local.tif> <regional.tif> <MOON_ME|MOON_PA> <blend_m> <regional_offset_m>
//!        [azimuths=360] [observer_height_m=2] [start_m=local half extent]
//!
//! Marches outward from the site centre along equal azimuth steps, measured
//! in the terrain-local frame from +X toward +Z, through the composed
//! local/regional surface. Each sample is lowered by the body-curvature
//! sagitta d²/2R, because the DEM heights are radial while the site frame is
//! tangent. The highest elevation angle per azimuth is the skyline. Prints a
//! `lunco:terrain:farHorizonElevationDeg` attribute ready to paste into the
//! terrain prim. Use a regional product that reaches the distant massifs:
//! near the poles that means on the order of 100 km or more.

use std::sync::Arc;

use lunco_geotiff::LunarFrame;
use lunco_terrain_bake::{dem, regional::RegisteredRegionalSurface};

/// IAU mean lunar radius, metres.
const MOON_RADIUS_M: f64 = 1_737_400.0;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    if !(5..=8).contains(&args.len()) {
        return Err("usage: far_horizon <local.tif> <regional.tif> <MOON_ME|MOON_PA> <blend_m> <regional_offset_m> [azimuths=360] [observer_height_m=2] [start_m]".into());
    }
    let frame = LunarFrame::parse(&args[2]).ok_or("unrecognized declared lunar frame")?;
    let blend: f64 = args[3].parse()?;
    let offset: f64 = args[4].parse()?;
    let azimuths: usize = args.get(5).map_or(Ok(360), |a| a.parse())?;
    let observer_height: f64 = args.get(6).map_or(Ok(2.0), |a| a.parse())?;
    if azimuths < 4 {
        return Err("at least four azimuths are needed".into());
    }
    let (local, mut local_geo) = dem::height_grid_and_transform(&std::fs::read(&args[0])?)?;
    if local_geo.frame.is_some_and(|actual| actual != frame) {
        return Err("declared local frame conflicts with the GeoTIFF".into());
    }
    local_geo.frame = Some(frame);
    let (regional, regional_geo) = dem::height_grid_and_transform(&std::fs::read(&args[1])?)?;
    let local = Arc::new(local);
    let regional = Arc::new(regional);
    let start: f64 = args
        .get(7)
        .map_or(Ok(f64::from(local.half_extent)), |a| a.parse())?;
    let step = f64::from(regional.spacing()).max(1.0);
    let pair = RegisteredRegionalSurface::new(
        local.clone(),
        local_geo,
        regional.clone(),
        regional_geo,
        blend,
        offset,
    )?;
    let observer = pair.height_at(0.0, 0.0)? + observer_height;
    let mut skyline = Vec::with_capacity(azimuths);
    let mut reach = f64::INFINITY;
    for i in 0..azimuths {
        let azimuth = std::f64::consts::TAU * i as f64 / azimuths as f64;
        let (dx, dz) = (azimuth.cos(), azimuth.sin());
        // Start just below the geometric horizon, so open sky reads as the
        // curvature dip rather than an arbitrary zero.
        let mut best = f64::NEG_INFINITY;
        let mut distance = start.max(step);
        let mut last = distance;
        while let Ok(height) = pair.height_at(dx * distance, dz * distance) {
            let drop = distance * distance / (2.0 * MOON_RADIUS_M);
            best = best.max((height - drop - observer).atan2(distance));
            last = distance;
            distance += step;
        }
        if !best.is_finite() {
            return Err(
                format!("azimuth {i}: the regional DEM does not reach beyond {start} m").into(),
            );
        }
        reach = reach.min(last);
        skyline.push(best.to_degrees());
    }
    eprintln!(
        "{azimuths} azimuths, {step} m steps, from {start} m to at least {reach:.0} m; \
         highest skyline {:.3} deg, lowest {:.3} deg",
        skyline.iter().copied().fold(f64::NEG_INFINITY, f64::max),
        skyline.iter().copied().fold(f64::INFINITY, f64::min)
    );
    let values: Vec<String> = skyline.iter().map(|e| format!("{e:.4}")).collect();
    println!(
        "float[] lunco:terrain:farHorizonElevationDeg = [{}]",
        values.join(", ")
    );
    Ok(())
}
