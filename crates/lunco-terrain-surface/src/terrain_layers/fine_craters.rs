//! The `fine_craters` layer: small craters and hummocks that the terrain shader shades for every pixel, and that the
//! drawn mesh and the contact ground carry as heights. See [`lunco_terrain_core::fine_craters`].

use std::sync::Arc;

use lunco_materials::ParamValue;
use lunco_terrain_core::{ClearStrip, FineCraters};

use super::{LayerAttrSource, TerrainLayer};
use crate::oracle::HeightContribution;

/// Smallest crater radius (m) that is worth a warning when contacts leave it out: half the radius of a small rover wheel.
const FELT_RADIUS_M: f64 = 0.15;

struct FineCratersLayer {
    spec: FineCraters,
    /// Largest radius beyond the fine map (m); shaded only.
    outside_radius: f64,
}

/// Parse a `lunco:layer = "fine_craters"` prim. Unset or zero attributes take the defaults of [`FineCraters`]:
/// `minFeature`/`maxFeature` (radii, m), `outsideMaxFeature`, `density` (0 to 1), `depthRatio` (fresh),
/// `depthRatioOld`, `freshness`, `amplitude` (steepness of the hummocks; -1 for none), `reliefScale` (their longest wave, m), `seed`, and two
/// strips `clearFrom`/`clearTo`/`clearRadius`/`clearMaxFeature` and the same with `clear2`.
pub(super) fn parse_fine_craters_layer(a: &dyn LayerAttrSource) -> Option<Arc<dyn TerrainLayer>> {
    if a.get_bool("enabled") == Some(false) {
        return None;
    }
    let d = FineCraters::default();
    let or = |name: &str, default: f64| a.get_f64(name).filter(|v| *v != 0.0).unwrap_or(default);
    let strip = |name: &str| {
        let from = a.get_vec2(&format!("{name}From")).unwrap_or_default();
        ClearStrip {
            from,
            to: a.get_vec2(&format!("{name}To")).unwrap_or(from),
            radius: or(&format!("{name}Radius"), 0.0),
            max_radius: or(&format!("{name}MaxFeature"), 0.0),
        }
    };
    let max_radius = or("maxFeature", d.max_radius);
    let spec = FineCraters {
        seed: (a.get_i64("seed").unwrap_or(i64::from(d.seed)) & 0xFF_FFFF) as u32,
        density: or("density", d.density).clamp(0.0, 1.0),
        max_radius,
        min_radius: or("minFeature", d.min_radius),
        depth_old: or("depthRatioOld", d.depth_old),
        depth_fresh: or("depthRatio", d.depth_fresh),
        freshness: or("freshness", d.freshness),
        swell_slope: or("amplitude", d.swell_slope).max(0.0),
        swell_wave: or("reliefScale", d.swell_wave),
        clear: [strip("clear"), strip("clear2")],
        ..d
    };
    Some(Arc::new(FineCratersLayer {
        outside_radius: or("outsideMaxFeature", max_radius),
        spec,
    }))
}

impl TerrainLayer for FineCratersLayer {
    fn id(&self) -> &'static str {
        "fine_craters"
    }

    fn height_modifier(&self, _half_extent: f32) -> Option<HeightContribution> {
        let s = &self.spec;
        let mut key = lunco_precompute::Fnv1a::new();
        // Version of the function: raise it when hash, profile or size classes change.
        key.write_bytes(b"fine_craters/1");
        key.write_u64(u64::from(s.seed));
        for v in [
            s.density,
            s.max_radius,
            s.min_radius,
            s.depth_old,
            s.depth_fresh,
            s.freshness,
            s.swell_slope,
            s.swell_wave,
        ] {
            key.write_u64(v.to_bits());
        }
        for c in &s.clear {
            for v in [
                c.from[0],
                c.from[1],
                c.to[0],
                c.to[1],
                c.radius,
                c.max_radius,
            ] {
                key.write_u64(v.to_bits());
            }
        }
        Some(HeightContribution {
            modifier: Arc::new(s.clone()),
            content_key: key.finish(),
        })
    }

    fn look_params(&self) -> Vec<(&'static str, ParamValue)> {
        let s = &self.spec;
        let [a, b] = s.clear;
        let v4 = |v: [f64; 4]| ParamValue::Vec4(v.map(|v| v as f32));
        vec![
            (
                "fine_craters",
                v4([f64::from(s.seed), s.density, s.max_radius, s.min_radius]),
            ),
            (
                "fine_craters_shape",
                v4([s.depth_old, s.depth_fresh, s.freshness, s.swell_slope]),
            ),
            (
                "fine_craters_reach",
                v4([s.swell_wave, self.outside_radius, 0.0, 0.0]),
            ),
            (
                "fine_craters_clear_a",
                v4([a.from[0], a.from[1], a.to[0], a.to[1]]),
            ),
            (
                "fine_craters_clear_b",
                v4([b.from[0], b.from[1], b.to[0], b.to[1]]),
            ),
            (
                "fine_craters_clear",
                v4([a.radius, a.max_radius, b.radius, b.max_radius]),
            ),
        ]
    }

    fn missed_by_contacts(&self, step: f64) -> Option<[f64; 2]> {
        self.spec.missed_by_contacts(step, FELT_RADIUS_M)
    }
}
