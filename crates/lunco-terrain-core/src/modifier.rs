//! The height-modifier stack — the ordered, runtime-dynamic composition of terrain
//! layers and edits.
//!
//! Static nesting (`CraterField<Dem>`) composes modifiers at compile time, but a
//! *dynamic* terrain — several crater layers, a dug pit, a flattened landing pad,
//! all added and removed at runtime from USD prims or a tool — needs a **runtime
//! list of heterogeneous modifiers folded over a base**. That is
//! [`LayeredHeightSource`]: `base` then each [`HeightModifier`] in order, so the
//! composed surface is `Edit_n ∘ … ∘ Craters ∘ Dem`.
//!
//! A [`HeightModifier`] takes the height accumulated so far and returns the new
//! height — `apply(x, z, h_in) -> h_out`. That single shape expresses **additive**
//! edits (a crater or a dig brush adds a delta) *and* **replacing** edits (a flatten
//! pulls the surface toward a target plane and must see the current height to blend
//! from it). Order matters: flatten-then-crater ≠ crater-then-flatten, exactly as USD
//! prim order defines the fold. Everything stays a pure function of its parts, so the
//! stack is deterministic, content-addressable, and peer-identical — the whole point.
//!
//! This is the substrate the dynamic-edit tools, per-layer identity, and the
//! schema-derived inspector attach to: adding a layer or a tool edit is "append a
//! modifier"; addressing one (edit / remove / reorder) is by its layer identity.

use std::sync::Arc;

use crate::source::{HeightEnclosure, HeightSource, bounds_add};

/// Reconstruction purpose at the common modifier-filter seam. Region-scoped
/// and unscoped sampling receive the same purpose and wavelength.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SamplingPurpose {
    Physical,
    Visual,
}

/// A layer that transforms the terrain height at a point. `apply` receives the height
/// produced by the base plus every lower modifier and returns the modified height, so
/// it can add to it (crater, brush) or pull it toward a target (flatten). Must be a
/// pure, deterministic function of position + input (same everywhere, every run).
pub trait HeightModifier: Send + Sync {
    /// The terrain shader shades this modifier's slopes itself, for every pixel. Heights include it; normals that
    /// are baked for the shader must leave it out, or it would be shaded twice.
    fn shaded_per_pixel(&self) -> bool {
        false
    }

    /// Modified height (metres) at world `(x, z)` given the accumulated `h_in`.
    fn apply(&self, x: f64, z: f64, h_in: f64) -> f64;
    /// Conservative composed-height enclosure over `[min_x,min_z,max_x,max_z]`.
    /// `None` means this modifier cannot certify an occlusion query; consumers
    /// must expose unavailable data rather than assuming clear terrain.
    fn height_bounds(&self, _rect: [f64; 4], _input: [f64; 2]) -> Option<[f64; 2]> {
        None
    }

    /// Fold one certified height model. Generic replacing/scaling modifiers
    /// consume the scalar interval; additive owners can preserve or update the
    /// affine plane without discarding the independent scalar certificate.
    fn height_enclosure(&self, rect: [f64; 4], input: HeightEnclosure) -> Option<HeightEnclosure> {
        let height = self.height_bounds(rect, input.height)?;
        let p = input.plane.height_bounds(rect);
        Some(HeightEnclosure {
            height,
            plane: input.plane,
            residual: bounds_add(height, [-p[1], -p[0]]),
        })
    }

    /// For **detail-synthesising** modifiers (procedural over-zoom): a variant of
    /// this modifier Nyquist-gated for a consumer sampling at `min_wavelength`
    /// metres — features below that scale fade out instead of aliasing, and the
    /// synthesis cost drops with them. Default `None`: the modifier is
    /// resolution-independent (craters, brushes, flattens) and is used as-is.
    fn with_min_wavelength(
        &self,
        _min_wavelength: f64,
        _purpose: SamplingPurpose,
    ) -> Option<Arc<dyn HeightModifier>> {
        None
    }

    /// For modifiers backed by a **placement set** (crater fields): a variant
    /// holding only what can affect the world box `[min, max]` at
    /// `min_wavelength`, for a consumer that bakes a known footprint at a known
    /// pitch (tile mesh, collider tile, derived maps).
    ///
    /// Every such bake knows its region up front, so answering "which
    /// placements are near?" once beats answering it per sample — and lets a
    /// coarse bake discard the sub-sample population in one pass instead of
    /// rejecting it tens of thousands of times. The returned modifier MUST be
    /// value-identical to the unscoped modifier (under the same gate and purpose) everywhere inside
    /// `[min, max]`; it is a bake-scoped view, and callers must not sample it
    /// outside that box.
    ///
    /// Default `None`: the modifier has no placement set to scope (brushes,
    /// flattens, curvature, procedural over-zoom) and the caller falls back to
    /// [`Self::with_min_wavelength`].
    fn for_region(
        &self,
        _min: [f64; 2],
        _max: [f64; 2],
        _min_wavelength: f64,
        _purpose: SamplingPurpose,
    ) -> Option<Arc<dyn HeightModifier>> {
        None
    }
}

/// A base [`HeightSource`] plus an ordered stack of [`HeightModifier`]s folded over
/// it — the runtime-dynamic, multi-layer terrain surface. Append / remove / reorder
/// modifiers to add craters, dig pits, or flatten pads; the composed source is always
/// the current truth, so "modify" and "describe" are the same operation.
///
/// The base is a **generic parameter**, not `Arc<dyn HeightSource>`: every bake
/// inner loop samples the base once per sample, and virtual dispatch there
/// blocked inlining across whole-grid kernels. Only the modifier LIST stays
/// dynamic — that is the runtime-editable part. (Values are unchanged either
/// way; dispatch is not part of the deterministic contract.)
#[derive(Clone)]
pub struct LayeredHeightSource<S> {
    /// The surface everything folds over (DEM, globe, analytic).
    pub base: S,
    /// Modifiers applied in order — index 0 first, last on top.
    pub modifiers: Vec<Arc<dyn HeightModifier>>,
}

impl<S: HeightSource> LayeredHeightSource<S> {
    /// A stack over `base` with no modifiers (samples `base` directly).
    pub fn new(base: S) -> Self {
        Self {
            base,
            modifiers: Vec::new(),
        }
    }

    /// Builder: append a modifier and return self.
    pub fn with(mut self, m: Arc<dyn HeightModifier>) -> Self {
        self.modifiers.push(m);
        self
    }

    /// Append a modifier on top of the stack.
    pub fn push(&mut self, m: Arc<dyn HeightModifier>) {
        self.modifiers.push(m);
    }

    /// Number of modifiers in the stack.
    pub fn len(&self) -> usize {
        self.modifiers.len()
    }

    /// Whether the stack has no modifiers.
    pub fn is_empty(&self) -> bool {
        self.modifiers.is_empty()
    }
}

impl<S: HeightSource> HeightSource for LayeredHeightSource<S> {
    fn height_at(&self, x: f64, z: f64) -> f64 {
        let mut h = self.base.height_at(x, z);
        for m in &self.modifiers {
            h = m.apply(x, z, h);
        }
        h
    }
}

/// A radial **brush** edit: adds `amplitude` metres at the centre, smoothly falling to
/// zero at `radius`. Positive amplitude raises a berm, negative digs a pit. The
/// generic dig/raise tool — `CraterField` is the parametric-profile cousin; this is
/// the free-placement brush a modelling tool drops.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BrushModifier {
    /// Centre `[x, z]` (metres).
    pub center: [f64; 2],
    /// Falloff radius (metres): contribution is zero at and beyond this.
    pub radius: f64,
    /// Peak height change at the centre (metres). `+` raises, `−` digs.
    pub amplitude: f64,
}

impl BrushModifier {
    pub fn new(center: [f64; 2], radius: f64, amplitude: f64) -> Self {
        Self {
            center,
            radius,
            amplitude,
        }
    }

    /// The brush's additive delta (metres) at `(x, z)` — smooth bump, zero outside.
    #[inline]
    pub fn delta_at(&self, x: f64, z: f64) -> f64 {
        if self.radius <= 0.0 {
            return 0.0;
        }
        let d = (dist2(self.center, [x, z]).sqrt()) / self.radius;
        if d >= 1.0 {
            return 0.0;
        }
        // 1 at centre → 0 at edge, C1-smooth (so the collider slope stays sane).
        self.amplitude * (1.0 - smoothstep(d))
    }
}

impl HeightModifier for BrushModifier {
    fn height_enclosure(&self, rect: [f64; 4], input: HeightEnclosure) -> Option<HeightEnclosure> {
        Some(input.add_delta(self.height_bounds(rect, [0.0; 2])?))
    }
    fn height_bounds(&self, rect: [f64; 4], input: [f64; 2]) -> Option<[f64; 2]> {
        let near = [
            self.center[0].clamp(rect[0], rect[2]),
            self.center[1].clamp(rect[1], rect[3]),
        ];
        let far = [
            if (rect[0] - self.center[0]).abs() > (rect[2] - self.center[0]).abs() {
                rect[0]
            } else {
                rect[2]
            },
            if (rect[1] - self.center[1]).abs() > (rect[3] - self.center[1]).abs() {
                rect[1]
            } else {
                rect[3]
            },
        ];
        let a = self.delta_at(near[0], near[1]);
        let b = self.delta_at(far[0], far[1]);
        Some([input[0] + a.min(b), input[1] + a.max(b)])
    }
    #[inline]
    fn apply(&self, x: f64, z: f64, h_in: f64) -> f64 {
        h_in + self.delta_at(x, z)
    }
}

/// A **flatten** edit: pulls the surface toward `target_y` inside `radius`, blending
/// back to the existing terrain at the edge. This is the modifier that *needs* the
/// incoming height — it replaces rather than adds — which is why [`HeightModifier`]
/// threads `h_in`. The "level a landing pad" tool.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FlattenModifier {
    /// Centre `[x, z]` (metres).
    pub center: [f64; 2],
    /// Radius (metres): full flatten at the centre, no effect at and beyond this.
    pub radius: f64,
    /// The height (metres) to flatten toward.
    pub target_y: f64,
}

impl FlattenModifier {
    pub fn new(center: [f64; 2], radius: f64, target_y: f64) -> Self {
        Self {
            center,
            radius,
            target_y,
        }
    }

    /// Blend weight toward `target_y` at `(x, z)`: 1 at centre, 0 at the edge.
    #[inline]
    pub fn weight_at(&self, x: f64, z: f64) -> f64 {
        if self.radius <= 0.0 {
            return 0.0;
        }
        let d = (dist2(self.center, [x, z]).sqrt()) / self.radius;
        if d >= 1.0 {
            return 0.0;
        }
        1.0 - smoothstep(d)
    }
}

impl HeightModifier for FlattenModifier {
    fn height_bounds(&self, rect: [f64; 4], input: [f64; 2]) -> Option<[f64; 2]> {
        let near = [
            self.center[0].clamp(rect[0], rect[2]),
            self.center[1].clamp(rect[1], rect[3]),
        ];
        let far = [
            if (rect[0] - self.center[0]).abs() > (rect[2] - self.center[0]).abs() {
                rect[0]
            } else {
                rect[2]
            },
            if (rect[1] - self.center[1]).abs() > (rect[3] - self.center[1]).abs() {
                rect[1]
            } else {
                rect[3]
            },
        ];
        let weights = [
            self.weight_at(near[0], near[1]),
            self.weight_at(far[0], far[1]),
        ];
        let v = weights
            .into_iter()
            .flat_map(|w| input.map(|h| h + (self.target_y - h) * w));
        let (mut lo, mut hi) = (f64::INFINITY, f64::NEG_INFINITY);
        for h in v {
            lo = lo.min(h);
            hi = hi.max(h);
        }
        Some([lo, hi])
    }
    #[inline]
    fn apply(&self, x: f64, z: f64, h_in: f64) -> f64 {
        let w = self.weight_at(x, z);
        h_in + (self.target_y - h_in) * w // lerp(h_in, target_y, w)
    }
}

/// **Body curvature**: curves a tangent-plane DEM patch down onto its parent
/// body's sphere.
///
/// A site-anchored DEM is authored in the local tangent frame (`y = 0` is the
/// plane tangent to the sphere at the site point), while the celestial globe
/// tiles ride the true sphere — so a flat patch floats above the globe by the
/// sagitta `R − √(R² − d²)` (≈ 37 m at an 8 km patch edge on the Moon) and
/// visibly doubles over it. This modifier, folded LAST over the composed
/// surface, makes every oracle consumer (tile meshes, colliders, shadow
/// heightfield, height queries) agree with the sphere:
///
/// * subtracts the sagitta at the true radial distance (curvature IS radial);
/// * preserves the composed DEM exactly at every sampled point;
/// * applies no extrapolated apron, cap, wall, or boundary relief.
///
/// **`datum_m` is what makes this safe on an absolute-datum DEM.** LROC/LOLA
/// products state elevations against the body datum, and the pipeline never
/// rebases them, so a real site reads −1918 m (Hadley) or +1946 m (the moonbase
/// ridge) at *every* point — that offset is the site's elevation, not relief.
/// The body radius and datum are used only to compute the physical site sphere;
/// the authored elevation itself remains untouched.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BodyCurvature {
    /// Body mean radius (metres).
    pub radius_m: f64,
    /// Site elevation (metres, body datum), used to obtain the local sphere
    /// radius. Zero for a DEM already expressed relative to the body radius.
    pub datum_m: f64,
}

impl BodyCurvature {
    pub fn new(radius_m: f64, datum_m: f64) -> Self {
        Self { radius_m, datum_m }
    }
}

impl HeightModifier for BodyCurvature {
    fn height_enclosure(&self, rect: [f64; 4], input: HeightEnclosure) -> Option<HeightEnclosure> {
        Some(input.add_delta(self.height_bounds(rect, [0.0; 2])?))
    }
    fn height_bounds(&self, rect: [f64; 4], input: [f64; 2]) -> Option<[f64; 2]> {
        let near = [
            0.0_f64.clamp(rect[0], rect[2]),
            0.0_f64.clamp(rect[1], rect[3]),
        ];
        let far = [
            rect[0].abs().max(rect[2].abs()),
            rect[1].abs().max(rect[3].abs()),
        ];
        Some([
            self.apply(far[0], far[1], input[0]),
            self.apply(near[0], near[1], input[1]),
        ])
    }
    #[inline]
    fn apply(&self, x: f64, z: f64, h_in: f64) -> f64 {
        // The ground rides the sphere at the SITE's radius, not the mean one —
        // a 1.9 km datum offset changes the sagitta by ~0.1% of itself, but it
        // keeps the curvature transform on the physical site sphere.
        let r = self.radius_m + self.datum_m;
        // Sphere height below the tangent plane at RADIAL distance d (exact, not
        // the d²/2R approximation — free in f64).
        let sag = (r * r - (x * x + z * z)).max(0.0).sqrt() - r;
        h_in + sag
    }
    // No `with_min_wavelength` override: planet-scale wavelength, never aliases.
}

#[inline]
fn dist2(a: [f64; 2], b: [f64; 2]) -> f64 {
    let dx = a[0] - b[0];
    let dz = a[1] - b[1];
    dx * dx + dz * dz
}

#[inline]
fn smoothstep(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crater::{Crater, CraterField, Craters};
    use crate::source::{HeightPlane, bounds_add};

    /// Constant base so modifier contributions read directly.
    struct Flat(f64);
    impl HeightSource for Flat {
        fn height_at(&self, _x: f64, _z: f64) -> f64 {
            self.0
        }
    }

    #[test]
    fn affine_enclosures_compose_additive_scaling_and_replacing_modifiers() {
        struct Scale(f64);
        impl HeightModifier for Scale {
            fn apply(&self, _: f64, _: f64, input: f64) -> f64 {
                self.0 * input
            }
            fn height_bounds(&self, _: [f64; 4], input: [f64; 2]) -> Option<[f64; 2]> {
                let a = input[0] * self.0;
                let b = input[1] * self.0;
                Some([a.min(b), a.max(b)])
            }
        }
        struct Replace;
        impl HeightModifier for Replace {
            fn apply(&self, _: f64, _: f64, _: f64) -> f64 {
                3.0
            }
            fn height_bounds(&self, _: [f64; 4], _: [f64; 2]) -> Option<[f64; 2]> {
                Some([3.0; 2])
            }
        }
        let plane = HeightPlane {
            origin: [0.0; 2],
            height: 4.0,
            gradient: [0.4, -0.2],
        };
        let modifiers: Vec<Box<dyn HeightModifier>> = vec![
            Box::new(BrushModifier::new([0.0; 2], 2.0, -0.3)),
            Box::new(Scale(-1.5)),
            Box::new(Replace),
            Box::new(FlattenModifier::new([0.0; 2], 2.0, 7.0)),
        ];
        let rect = [-1.0, -0.75, 0.8, 0.9];
        let mut model = HeightEnclosure {
            height: bounds_add(plane.height_bounds(rect), [-0.01, 0.02]),
            plane,
            residual: [-0.01, 0.02],
        };
        for (index, modifier) in modifiers.iter().enumerate() {
            model = modifier.height_enclosure(rect, model).unwrap();
            assert!(model.is_valid(rect));
            for z in 0..=8 {
                for x in 0..=8 {
                    for residual in [-0.01, 0.02] {
                        let wx = rect[0] + (rect[2] - rect[0]) * x as f64 / 8.0;
                        let wz = rect[1] + (rect[3] - rect[1]) * z as f64 / 8.0;
                        let reference = plane.height_at(wx, wz);
                        let height = modifiers[..=index]
                            .iter()
                            .fold(reference + residual, |h, m| m.apply(wx, wz, h));
                        let value = height - model.plane.height_at(wx, wz);
                        assert!(height >= model.height[0] && height <= model.height[1]);
                        assert!(
                            value >= model.residual[0] && value <= model.residual[1],
                            "{value} outside {model:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn empty_stack_is_base() {
        let s = LayeredHeightSource::new(Flat(7.0));
        assert!(s.is_empty());
        assert_eq!(s.height_at(1.0, 2.0), 7.0);
    }

    #[test]
    fn brush_raises_and_digs_locally() {
        let raise = BrushModifier::new([0.0, 0.0], 10.0, 5.0);
        let dig = BrushModifier::new([0.0, 0.0], 10.0, -5.0);
        assert!(
            (raise.delta_at(0.0, 0.0) - 5.0).abs() < 1e-12,
            "peak at centre"
        );
        assert_eq!(raise.delta_at(20.0, 0.0), 0.0, "zero outside radius");
        let up = LayeredHeightSource::new(Flat(0.0)).with(Arc::new(raise));
        let down = LayeredHeightSource::new(Flat(0.0)).with(Arc::new(dig));
        assert!(up.height_at(0.0, 0.0) > 4.0);
        assert!(down.height_at(0.0, 0.0) < -4.0);
        assert_eq!(up.height_at(100.0, 0.0), 0.0, "far field untouched");
    }

    #[test]
    fn flatten_reaches_target_and_blends_out() {
        // A sloped base; flatten a pad toward y = 3.
        struct Ramp;
        impl HeightSource for Ramp {
            fn height_at(&self, x: f64, _z: f64) -> f64 {
                x * 0.5
            }
        }
        let flat = FlattenModifier::new([0.0, 0.0], 20.0, 3.0);
        let s = LayeredHeightSource::new(Ramp).with(Arc::new(flat));
        assert!(
            (s.height_at(0.0, 0.0) - 3.0).abs() < 1e-9,
            "centre pulled to target"
        );
        assert!(
            (s.height_at(200.0, 0.0) - 100.0).abs() < 1e-9,
            "far field = raw ramp"
        );
    }

    #[test]
    fn fold_order_matters() {
        // Crater (adds −depth) then flatten (pull to 0) ≠ flatten then crater.
        let crater = Craters::new(vec![Crater {
            center: [0.0, 0.0],
            radius: 10.0,
            depth: 4.0,
            rim_height: 0.0,
            softness: 0.0,
            bowl_power: 4.0,
        }]);
        let flat = FlattenModifier::new([0.0, 0.0], 30.0, 0.0);
        let crater_then_flat = LayeredHeightSource::new(Flat(0.0))
            .with(Arc::new(crater.clone()))
            .with(Arc::new(flat));
        let flat_then_crater = LayeredHeightSource::new(Flat(0.0))
            .with(Arc::new(flat))
            .with(Arc::new(crater));
        // Flatten-last wipes the crater at the centre (pulled to 0); crater-last keeps it.
        assert!(
            (crater_then_flat.height_at(0.0, 0.0)).abs() < 1e-9,
            "flatten last → level"
        );
        assert!(
            flat_then_crater.height_at(0.0, 0.0) < -3.0,
            "crater last → still a bowl"
        );
    }

    #[test]
    fn craters_modifier_matches_crater_field() {
        // The extracted `Craters` modifier over a base equals the `CraterField` wrapper.
        let list = vec![
            Crater {
                center: [0.0, 0.0],
                radius: 10.0,
                depth: 2.0,
                rim_height: 0.4,
                softness: 0.0,
                bowl_power: 4.0,
            },
            Crater {
                center: [15.0, -8.0],
                radius: 6.0,
                depth: 1.5,
                rim_height: 0.3,
                softness: 0.0,
                bowl_power: 4.0,
            },
        ];
        let field = CraterField::new(Flat(5.0), list.clone());
        let stack = LayeredHeightSource::new(Flat(5.0)).with(Arc::new(Craters::new(list)));
        for gx in -30..30 {
            for gz in -30..30 {
                let (x, z) = (gx as f64 * 1.3, gz as f64 * 1.3);
                assert!((field.height_at(x, z) - stack.height_at(x, z)).abs() < 1e-12);
            }
        }
    }

    #[test]
    fn several_crater_layers_accumulate() {
        // Two crater modifiers (two layers) stack — deltas add.
        let a = Craters::new(vec![Crater {
            center: [0.0, 0.0],
            radius: 10.0,
            depth: 2.0,
            rim_height: 0.0,
            softness: 0.0,
            bowl_power: 4.0,
        }]);
        let b = Craters::new(vec![Crater {
            center: [0.0, 0.0],
            radius: 10.0,
            depth: 2.0,
            rim_height: 0.0,
            softness: 0.0,
            bowl_power: 4.0,
        }]);
        let one = LayeredHeightSource::new(Flat(0.0)).with(Arc::new(a.clone()));
        let two = LayeredHeightSource::new(Flat(0.0))
            .with(Arc::new(a))
            .with(Arc::new(b));
        assert!((two.height_at(0.0, 0.0) - 2.0 * one.height_at(0.0, 0.0)).abs() < 1e-9);
    }

    #[test]
    fn body_curvature_preserves_dem_and_hugs_sphere() {
        let r = 1.737e6;
        let c = BodyCurvature::new(r, 0.0);
        // Site centre: untouched (full relief, zero sagitta).
        assert!((c.apply(0.0, 0.0, 120.0) - 120.0).abs() < 1e-9);
        // Relief is kept, with only the physical sagitta subtracted.
        let d = 4000.0;
        let sag = (r * r - d * d).sqrt() - r;
        assert!(
            sag < -4.0,
            "sagitta at 4 km must be metres-scale, got {sag}"
        );
        assert!((c.apply(d, 0.0, 50.0) - (50.0 + sag)).abs() < 1e-6);
        let outside = 20_000.0;
        let sag_o = (r * r - outside * outside).sqrt() - r;
        assert!((c.apply(outside, 0.0, 300.0) - (300.0 + sag_o)).abs() < 1e-6);
    }

    /// An absolute-datum DEM (Hadley reads ≈ −1918 m at every point) must keep
    /// its authored elevation exactly; curvature must not move it toward zero.
    #[test]
    fn body_curvature_preserves_absolute_datum() {
        let (r, datum) = (1.737e6, -1918.0);
        let c = BodyCurvature::new(r, datum);
        assert!((c.apply(0.0, 0.0, -1947.6) - -1947.6).abs() < 1e-6);
        let local_radius = r + datum;
        let sag = (local_radius * local_radius - 2.0 * 700.0f64.powi(2)).sqrt() - local_radius;
        assert!((c.apply(-700.0, -700.0, -1800.0) - (-1800.0 + sag)).abs() < 1e-6);
    }

    #[test]
    fn deterministic() {
        let s = LayeredHeightSource::new(Flat(1.0))
            .with(Arc::new(BrushModifier::new([2.0, 3.0], 8.0, -1.5)))
            .with(Arc::new(FlattenModifier::new([0.0, 0.0], 5.0, 0.0)));
        assert_eq!(s.height_at(1.0, 1.0), s.height_at(1.0, 1.0));
    }
}
