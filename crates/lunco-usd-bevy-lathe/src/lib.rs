//! Parametric lathes: a `UsdGeomNurbsPatch` that keeps its DEFINITION on the
//! entity and regenerates its `Mesh` when that definition changes.
//!
//! ## Why the definition is retained
//!
//! Tessellating a patch at load and discarding its definition leaves nothing
//! downstream able to see what the surface IS, only what it was tessellated into.
//! Two things follow:
//!
//! - **Nothing can edit it.** The scripting bridge reflects COMPONENTS, so with no
//!   component `set(me, "NurbsPatch.points", pts)` fails with `unknown type
//!   'NurbsPatch'`. The only reach left is a per-frame actuator re-lathing the patch
//!   every tick — wasted work (a nozzle's shape does not change while the engine
//!   burns) and an error thrown 25×/second that masks every other scenario error.
//! - **The shape gets authored twice.** A bell carrying literal control points AND a
//!   `LunCoProgramAPI` whose `inputs:` say what the bell is — throat, exit, length,
//!   contour — has two spellings of one shape, free to disagree: a drawn contour
//!   exponent of ≈1.3 (a flaring cone) against a declared 0.55 (a real bell).
//!   Making that disagreement observable is a tripwire, not a fix. Deriving the
//!   control net from the profile is the fix.
//!
//! ## The shape
//!
//! [`NurbsSurface`] is the patch's definition, retained on the spawned entity and
//! change-detectable. [`UsdLathe`] is the *parametric* layer above it: a named
//! profile plus its numbers. The pipeline is two hops, each gated on `Changed`:
//!
//! ```text
//!   UsdLathe  ──Changed──►  NurbsSurface  ──Changed──►  Mesh
//!  (parameters)            (control net)              (triangles)
//! ```
//!
//! Both hops are writable from a script, because both are real reflected
//! components:
//!
//! ```text
//!   set(id, "UsdLathe.profile.exit_radius", 1.6)   // re-lathes, then re-meshes
//!   set(id, "NurbsSurface.points", [[x,y,z], ...]) // re-meshes only
//! ```
//!
//! Neither system runs on an unchanged entity — that is the whole point, and it is
//! enforced by the `Changed<T>` filters rather than by a dirty flag anyone can
//! forget to clear.
//!
//! ## Why the lathe evaluates HERE and not in Modelica
//!
//! `LunCo.Propulsion.BellNozzle` owns the ENGINEERING — expansion ratio, thrust
//! coefficient, Isp, thrust. It does not own the shape; it *consumes* the shape's
//! four numbers. Routing the drawn geometry through the solver would make a static
//! surface depend on a running simulation (and on solver step order at load), for a
//! quantity that is a closed-form function of parameters the USD already carries.
//!
//! So both sides evaluate the SAME LAW from the SAME AUTHORED NUMBERS:
//!
//! ```text
//!   r(s) = throat + (exit - throat) * s^contour ,  s = i / (rings - 1)
//! ```
//!
//! which is verbatim the model's own `r_station_1` / `r_station_2` definition
//! (stations at s = 1/3 and 2/3 — i.e. the 4-ring control net, spelled out). The
//! model's outputs stop being a tripwire for a mismatch that existed and become a
//! live cross-check that agrees by construction.
//!
//! ## What is preserved exactly
//!
//! The u-direction is the classic rational 4-arc circle — 9 control points, √2/2 on
//! the diagonals, doubled interior knots, order 3 — and is generated, not authored,
//! so it cannot drift. That is what keeps the exit rim and the dish edge genuinely
//! ROUND instead of an octagon. Dropping those weights turns a 0.58 m rim into a
//! 0.62 m bulge at the diagonals; see the rationality tests in
//! [`lunco_usd_geometry::nurbs`].

use bevy::prelude::*;

/// √2/2 — the weight on a rational circle's diagonal control points. A quarter
/// circle is *exactly* a rational quadratic with this middle weight and is not
/// representable polynomially at all.
const DIAG_W: f64 = std::f64::consts::FRAC_1_SQRT_2;

/// The knot vector of the 4-arc rational circle: doubled interior knots, so each
/// quarter is its own C0-joined conic segment.
const CIRCLE_U_KNOTS: [f64; 12] = [
    0.0, 0.0, 0.0, 0.25, 0.25, 0.5, 0.5, 0.75, 0.75, 1.0, 1.0, 1.0,
];

/// Control points per ring of the 4-arc rational circle (first == last, closing it).
const CIRCLE_U_COUNT: u32 = 9;

/// A `UsdGeomNurbsPatch`'s definition, retained on the entity that renders it.
///
/// Keeping the definition means the surface can be inspected, edited and regenerated
/// without re-reading USD — and, because it is a reflected `Component`, the
/// existing scripting bridge reaches it with no new verb:
/// `set(id, "NurbsSurface.points", [[x, y, z], ...])`.
///
/// `points` is **row-major over v**: `v_count` rings of `u_count` points, which is
/// USD's own `uVertexCount` × `vVertexCount` layout and what
/// [`lunco_usd_geometry::nurbs`] expects. `weights` follows the same order, or
/// is empty for the polynomial case.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component)]
pub struct NurbsSurface {
    /// Control net, row-major over v (`v_count` rings × `u_count` points).
    pub points: Vec<[f32; 3]>,
    /// One weight per control point, same order; empty ⇒ polynomial.
    pub weights: Vec<f64>,
    pub u_count: u32,
    pub v_count: u32,
    /// USD `order` = degree + 1.
    pub u_order: u32,
    pub v_order: u32,
    pub u_knots: Vec<f64>,
    pub v_knots: Vec<f64>,
    /// USD `orientation == "leftHanded"`: the net is wound the other way, so
    /// normals AND winding must both be flipped. See [`Self::mesh`].
    pub left_handed: bool,
}

impl NurbsSurface {
    /// Tessellate into a `Mesh` at the requested graphics quality. `None` when the definition is malformed —
    /// [`lunco_usd_geometry::nurbs::sample_nurbs_patch`] has already warned which
    /// guard fired.
    ///
    /// This is the UNTRIMMED build. Trimmed patches (`trimCurve:*`) keep their
    /// original load-time path in the USD visual loader and are not
    /// given a `NurbsSurface`, so they are never regenerated: a trim loop lives in
    /// the patch's parameter space and re-deriving it from a changed control net is
    /// a different problem than this one. Better to not offer the capability than to
    /// offer it wrong.
    pub fn mesh(&self, quality: lunco_render::RenderQualityProfile) -> Option<Mesh> {
        let (u_count, v_count) = (self.u_count as usize, self.v_count as usize);
        self.mesh_with_subdivisions(
            quality.nurbs_surface_subdivisions(u_count),
            quality.nurbs_surface_subdivisions(v_count),
        )
    }

    /// Tessellate the untrimmed surface at explicit parameter-grid resolutions.
    ///
    /// This is the shared geometry operation used by both viewer-quality
    /// projection and authored collision derivation. Keeping the actual surface
    /// evaluator and topology here means those paths can choose independent
    /// policies without drifting in NURBS semantics.
    pub fn mesh_with_subdivisions(&self, u_steps: usize, v_steps: usize) -> Option<Mesh> {
        use bevy::asset::RenderAssetUsages;
        use bevy_mesh::PrimitiveTopology;

        if u_steps == 0 || v_steps == 0 {
            return None;
        }
        let (u_count, v_count) = (self.u_count as usize, self.v_count as usize);

        let grid = lunco_usd_geometry::nurbs::sample_nurbs_patch(
            &self.points,
            &self.weights,
            u_count,
            v_count,
            self.u_order as usize,
            self.v_order as usize,
            &self.u_knots,
            &self.v_knots,
            u_steps,
            v_steps,
        );
        if grid.is_empty() {
            return None;
        }

        let cols = u_steps + 1;
        let mut positions = Vec::with_capacity(grid.len());
        let mut normals = Vec::with_capacity(grid.len());
        let mut uvs = Vec::with_capacity(grid.len());
        for s in &grid {
            positions.push(s.position);
            normals.push(s.normal);
            uvs.push(s.uv);
        }

        let mut indices = Vec::with_capacity(u_steps * v_steps * 6);
        for r in 0..v_steps {
            for c in 0..u_steps {
                let (a, b, d, e) = (
                    (r * cols + c) as u32,
                    (r * cols + c + 1) as u32,
                    ((r + 1) * cols + c) as u32,
                    ((r + 1) * cols + c + 1) as u32,
                );
                // Winding must agree with the vertex normals, which come from
                // `sample_nurbs_patch_at` as dP/du x dP/dv. `[a, e, d]` / `[a, b, e]`
                // gives each face that same handedness; the opposite pairing renders
                // black under `doubleSided` because the rasteriser draws the back
                // face and negates an already-correct normal. That is the HAB-1 dome.
                indices.extend_from_slice(&[a, e, d]);
                indices.extend_from_slice(&[a, b, e]);
            }
        }
        flip_if_left_handed(self.left_handed, &mut normals, &mut indices);

        let mut mesh = Mesh::new(
            PrimitiveTopology::TriangleList,
            RenderAssetUsages::default(),
        );
        mesh.insert_attribute(Mesh::ATTRIBUTE_POSITION, positions);
        mesh.insert_attribute(Mesh::ATTRIBUTE_NORMAL, normals);
        mesh.insert_attribute(Mesh::ATTRIBUTE_UV_0, uvs);
        mesh.insert_indices(bevy_mesh::Indices::U32(indices));
        Some(mesh)
    }
}

/// Reverse normals AND winding together for a `leftHanded` net.
///
/// A NURBS normal is `dP/du × dP/dv`, so which way it faces is a property of how
/// the control net was WOUND, not of the shape. Flipping normals alone is not
/// enough: back-face culling keys off winding, so a flipped normal on unflipped
/// triangles renders lit-but-invisible from the side you want. Both move together
/// or neither does.
pub fn flip_if_left_handed(left_handed: bool, normals: &mut [[f32; 3]], indices: &mut [u32]) {
    if !left_handed {
        return;
    }
    for n in normals.iter_mut() {
        n[0] = -n[0];
        n[1] = -n[1];
        n[2] = -n[2];
    }
    for tri in indices.chunks_exact_mut(3) {
        tri.swap(1, 2);
    }
}

/// A surface of revolution's profile: which curve is swept, and its numbers.
///
/// A profile is a function `s ∈ [0, 1] → (radius, height)` walked from station 0 to
/// station 1. Named rather than free-form because a name is what makes the
/// parameters mean something: `contour` is only "the bell exponent" inside `Bell`.
#[derive(Reflect, Clone, Debug, PartialEq)]
pub enum LatheProfile {
    /// Rocket engine bell, throat → exit, flaring DOWN (−Y).
    ///
    /// `r(s) = throat_radius + (exit_radius − throat_radius) · s^contour`,
    /// `y(s) = −length · s`.
    ///
    /// `contour = 1` is a straight cone; below 1 the flare is fast off the throat
    /// and eases toward the exit — the family Rao's method produces. The exponent is
    /// AUTHORED, not derived: a true Rao contour solves a method-of-characteristics
    /// problem needing chamber conditions the vehicle does not carry. This is the
    /// same law, verbatim, as `LunCo.Propulsion.BellNozzle`'s `r_station_*`.
    Bell {
        throat_radius: f32,
        exit_radius: f32,
        length: f32,
        contour: f32,
    },
    /// Parabolic dish reflector, apex → rim, opening UP (+Y).
    ///
    /// `r(s) = apex_radius + (rim_radius − apex_radius) · s`, `y(s) = r² / (4f)`.
    ///
    /// `apex_radius` is small but non-zero on purpose: a ring collapsed exactly to
    /// the axis is a degenerate row whose surface normal is a zero cross product,
    /// and a NaN normal renders as a black hole at the vertex of the dish.
    Paraboloid {
        apex_radius: f32,
        rim_radius: f32,
        focal_length: f32,
    },
}

impl LatheProfile {
    /// `(radius, height)` at normalised station `s ∈ [0, 1]`.
    pub fn at(&self, s: f32) -> (f32, f32) {
        match *self {
            LatheProfile::Bell {
                throat_radius,
                exit_radius,
                length,
                contour,
            } => {
                let t = libm::powf(s, contour);
                (
                    throat_radius + (exit_radius - throat_radius) * t,
                    -length * s,
                )
            }
            LatheProfile::Paraboloid {
                apex_radius,
                rim_radius,
                focal_length,
            } => {
                let r = apex_radius + (rim_radius - apex_radius) * s;
                (r, r * r / (4.0 * focal_length))
            }
        }
    }
}

/// A `NurbsPatch` generated by revolving a [`LatheProfile`] about +Y.
///
/// This is the component that makes the surface PARAMETRIC: change a number on it
/// and the control net — and then the mesh — follow, once, on the change.
///
/// Authored in USD on the patch prim:
///
/// ```usda
/// def NurbsPatch "Nozzle" (
///     prepend apiSchemas = ["LunCoLatheAPI"]
/// )
/// {
///     uniform token lunco:lathe:profile = "bell"
///     float lunco:lathe:throatRadius = 0.35
///     float lunco:lathe:exitRadius   = 1.35
///     float lunco:lathe:length       = 1.90
///     float lunco:lathe:contour      = 0.55
/// }
/// ```
///
/// No `points`, no `pointWeights`, no `uKnots`, no `uVertexCount` — those are
/// DERIVED, and authoring them alongside the parameters is the duplication this
/// component exists to delete.
///
/// The two knobs that are NOT derived — how many control rings the profile is
/// sampled at and the degree between them — are read from the STANDARD
/// `UsdGeomNurbsPatch` fields `vVertexCount` and `vOrder`, because that is what
/// those fields already mean. A `lunco:` spelling of them would be a second name
/// for a quantity USD has a first name for.
#[derive(Component, Reflect, Clone, Debug, PartialEq)]
#[reflect(Component)]
pub struct UsdLathe {
    pub profile: LatheProfile,
    /// Control rings along the profile. Each ring is a full rational circle.
    ///
    /// These are CONTROL points, not surface points: with `v_order = 3` the swept
    /// curve interpolates only the first and last ring and is pulled toward the
    /// interior ones. 4 is the authored default because it is exactly the station
    /// set `BellNozzle.mo` defines (s = 0, 1/3, 2/3, 1).
    pub rings: u32,
    /// USD `order` = degree + 1 along the profile. 3 (quadratic) gives a smooth,
    /// continuously-shaded sweep; 2 would put the control points exactly on the
    /// surface at the cost of visible faceting between rings.
    pub v_order: u32,
    /// Mirrors `orientation = "leftHanded"` onto the generated [`NurbsSurface`].
    pub left_handed: bool,
}

impl UsdLathe {
    /// Revolve the profile into a control net.
    ///
    /// The u direction is the exact rational 4-arc circle, generated here rather
    /// than authored so it cannot drift: 9 control points per ring with √2/2 on the
    /// diagonals and doubled interior knots. v walks the profile.
    pub fn surface(&self) -> Option<NurbsSurface> {
        if self.rings < 2 || self.v_order < 2 || self.v_order > self.rings {
            return None;
        }
        let valid_profile = match self.profile {
            LatheProfile::Bell {
                throat_radius,
                exit_radius,
                length,
                contour,
            } => {
                throat_radius.is_finite()
                    && throat_radius > 0.0
                    && exit_radius.is_finite()
                    && exit_radius > 0.0
                    && length.is_finite()
                    && length > 0.0
                    && contour.is_finite()
                    && (0.0..=1.0).contains(&contour)
            }
            LatheProfile::Paraboloid {
                apex_radius,
                rim_radius,
                focal_length,
            } => {
                apex_radius.is_finite()
                    && apex_radius > 0.0
                    && rim_radius.is_finite()
                    && rim_radius > 0.0
                    && focal_length.is_finite()
                    && focal_length > 0.0
            }
        };
        if !valid_profile {
            return None;
        }
        let rings = self.rings;
        let v_order = self.v_order;

        let mut points = Vec::with_capacity((rings * CIRCLE_U_COUNT) as usize);
        let mut weights = Vec::with_capacity((rings * CIRCLE_U_COUNT) as usize);
        for i in 0..rings {
            let s = i as f32 / (rings - 1) as f32;
            let (r, y) = self.profile.at(s);
            // The 4-arc form: on-circle points at 0/90/180/270 with weight 1, corner
            // points between them at (±r, ±r) with weight √2/2. First == last closes
            // the ring exactly rather than nearly.
            points.extend_from_slice(&[
                [r, y, 0.0],
                [r, y, r],
                [0.0, y, r],
                [-r, y, r],
                [-r, y, 0.0],
                [-r, y, -r],
                [0.0, y, -r],
                [r, y, -r],
                [r, y, 0.0],
            ]);
            weights.extend_from_slice(&[1.0, DIAG_W, 1.0, DIAG_W, 1.0, DIAG_W, 1.0, DIAG_W, 1.0]);
        }

        Some(NurbsSurface {
            points,
            weights,
            u_count: CIRCLE_U_COUNT,
            v_count: rings,
            u_order: 3,
            v_order,
            u_knots: CIRCLE_U_KNOTS.to_vec(),
            v_knots: truck_geometry::prelude::KnotVec::uniform_knot(
                (v_order - 1) as usize,
                (rings - v_order + 1) as usize,
            )
            .into(),
            left_handed: self.left_handed,
        })
    }
}

/// Read a prim's lathe parameters into a [`UsdLathe`].
///
/// The profile comes from `lunco:lathe:*`; its sampling is required in the
/// standard `UsdGeomNurbsPatch` fields `vVertexCount` and `vOrder`.
///
/// `None` when `lunco:lathe:profile` is absent — that is an ordinary hand-authored
/// patch, read from its `points` array as before. An UNKNOWN profile token warns
/// and also returns `None`: falling back to the (now deleted) point arrays would
/// render nothing at all, so the author needs to hear about the typo.
///
/// `real` throughout, not `scalar::<f64>` — `float lunco:lathe:contour = 0.55` is
/// the natural authoring and a strict `double` read of it is indistinguishable from
/// "unauthored", which would silently substitute a default.
pub fn read_lathe(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    path: &openusd::sdf::Path,
) -> Option<UsdLathe> {
    let kind = reader.text(path, "lunco:lathe:profile")?;
    let p = |name: &str, default: f32, valid: fn(f32) -> bool| -> Option<f32> {
        let value = match reader.real(path, name) {
            Some(value) => value as f32,
            None if reader.has_authored_attribute(path, name) => {
                error!(
                    "[usd-bevy] {} has an authored lathe parameter {name} with an unsupported value type",
                    path.as_str()
                );
                return None;
            }
            None => default,
        };
        if !valid(value) {
            error!(
                "[usd-bevy] {} has invalid lathe parameter {name} = {value}",
                path.as_str()
            );
            return None;
        }
        Some(value)
    };

    let profile = match kind.as_str() {
        "bell" => LatheProfile::Bell {
            throat_radius: p("lunco:lathe:throatRadius", 0.35, |v| {
                v.is_finite() && v > 0.0
            })?,
            exit_radius: p("lunco:lathe:exitRadius", 1.35, |v| v.is_finite() && v > 0.0)?,
            length: p("lunco:lathe:length", 1.90, |v| v.is_finite() && v > 0.0)?,
            contour: p("lunco:lathe:contour", 0.55, |v| {
                v.is_finite() && (0.0..=1.0).contains(&v)
            })?,
        },
        "paraboloid" => LatheProfile::Paraboloid {
            apex_radius: p("lunco:lathe:apexRadius", 0.02, |v| v.is_finite() && v > 0.0)?,
            rim_radius: p("lunco:lathe:rimRadius", 0.58, |v| v.is_finite() && v > 0.0)?,
            focal_length: p("lunco:lathe:focalLength", 0.35, |v| {
                v.is_finite() && v > 0.0
            })?,
        },
        other => {
            warn!(
                "[usd-bevy] {} declares `lunco:lathe:profile = \"{}\"`, which is not a \
                 known profile (`bell` | `paraboloid`) — no surface generated",
                path.as_str(),
                other
            );
            return None;
        }
    };

    // STANDARD UsdGeomNurbsPatch fields, not `lunco:` ones. How many control rings
    // the profile is sampled at, and the polynomial degree between them, are
    // properties of the PATCH — `vVertexCount` and `vOrder` already mean exactly
    // that, so a vendor namespace has nothing to add and would only give the same
    // quantity two spellings. Only the profile's SHAPE needs `lunco:`: USD has no
    // surface-of-revolution schema at all (the parametric gprims are Sphere / Cube /
    // Cylinder / Cone / Capsule / Plane, and NurbsPatch is a RESULT format — points
    // and knots — not a generator), so there is no standard field to reuse for
    // `profile`, `throatRadius`, `contour` and friends.
    let rings = read_required_nurbs_int(reader, path, "vVertexCount")? as u32;
    let v_order = read_required_nurbs_int(reader, path, "vOrder")? as u32;
    Some(UsdLathe {
        profile,
        rings,
        v_order,
        left_handed: reader.text(path, "orientation").as_deref() == Some("leftHanded"),
    })
}

/// Read a required standard `NurbsPatch` integer without inventing a sampling
/// profile when an author omitted or mistyped it.
pub fn read_required_nurbs_int(
    reader: &dyn lunco_usd_bevy_stage::read::UsdReadObject,
    path: &openusd::sdf::Path,
    name: &str,
) -> Option<usize> {
    match reader.integer(path, name) {
        Some(value) if value >= 2 => Some(value as usize),
        Some(value) => {
            error!(
                "[usd-bevy] {} has invalid NurbsPatch {} = {value}; expected an integer >= 2",
                path.as_str(),
                name
            );
            None
        }
        None if reader.has_authored_attribute(path, name) => {
            error!(
                "[usd-bevy] {} has an authored NurbsPatch {} with an unsupported value type",
                path.as_str(),
                name
            );
            None
        }
        None => {
            error!(
                "[usd-bevy] {} is missing required NurbsPatch {}",
                path.as_str(),
                name
            );
            None
        }
    }
}

/// Re-lathe the control net when a [`UsdLathe`]'s parameters change.
///
/// `Changed<UsdLathe>` — this does NOT run per frame. Bevy's change detection also
/// fires on insert, so the load-time net could come from here; it does not, because
/// the mesh must exist on the spawn frame rather than one frame later, and a patch
/// that pops in a frame late is exactly the kind of glitch that survives into a
/// recorded take.
///
/// The write to `NurbsSurface` is what propagates: it trips that component's own
/// change detection and [`regenerate_patch_meshes`] picks it up in the same frame,
/// given the ordering in the plugin. Guarded by an equality check so re-lathing to
/// an identical net does not cascade into a pointless retessellation.
pub fn relathe_changed(mut q: Query<(&UsdLathe, &mut NurbsSurface), Changed<UsdLathe>>) {
    for (lathe, mut surface) in &mut q {
        let Some(next) = lathe.surface() else {
            warn!("[usd-bevy] invalid UsdLathe parameters; retaining the previous surface");
            continue;
        };
        if *surface != next {
            *surface = next;
        }
    }
}

/// Rebuild the `Mesh` when a [`NurbsSurface`] changes.
///
/// `Changed<NurbsSurface>` — the "only on changes" requirement, enforced by the
/// query filter rather than a dirty flag. On an untouched scene this system
/// iterates nothing.
///
/// Private assets are updated in place. An immutable shared asset is detached
/// before this entity's surface edit, preserving other entities' geometry.
pub fn regenerate_patch_meshes(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut q: Query<
        (
            Entity,
            &NurbsSurface,
            &mut Mesh3d,
            Option<&Name>,
            Has<lunco_render::SharedMeshAsset>,
        ),
        Changed<NurbsSurface>,
    >,
    quality: Res<lunco_render::RenderingQualitySettings>,
) {
    let profile = match quality.validated_profile() {
        Ok(profile) => profile,
        Err(reason) => {
            warn!("[usd-bevy] invalid Graphics NURBS quality; retaining current meshes: {reason}");
            return;
        }
    };
    for (entity, surface, mut handle, name, shared) in &mut q {
        let Some(mesh) = surface.mesh(profile) else {
            warn!(
                "[usd-bevy] {} NurbsSurface changed but produced no samples — mesh left \
                 as it was (check the control net / knot vectors)",
                name.map(|n| n.as_str().to_string()).unwrap_or_default()
            );
            continue;
        };
        if shared {
            handle.0 = meshes.add(mesh);
            commands
                .entity(entity)
                .try_remove::<lunco_render::SharedMeshAsset>();
            continue;
        }
        let Some(mut slot) = meshes.get_mut(&handle.0) else {
            continue;
        };
        *slot = mesh;
    }
}

/// Rebuild every live untrimmed NURBS mesh when the graphics tessellation policy
/// changes. Quality is an explicit user setting, so existing geometry must update
/// immediately rather than only newly loaded patches adopting the new density.
pub fn retessellate_patch_meshes_on_quality_change(
    mut commands: Commands,
    mut meshes: ResMut<Assets<Mesh>>,
    mut q: Query<(
        Entity,
        &NurbsSurface,
        &mut Mesh3d,
        Option<&Name>,
        Has<lunco_render::SharedMeshAsset>,
    )>,
    quality: Res<lunco_render::RenderingQualitySettings>,
) {
    if !quality.is_changed() {
        return;
    }
    let profile = match quality.validated_profile() {
        Ok(profile) => profile,
        Err(reason) => {
            warn!("[usd-bevy] invalid Graphics NURBS quality; retaining current meshes: {reason}");
            return;
        }
    };
    for (entity, surface, mut handle, name, shared) in &mut q {
        let Some(mesh) = surface.mesh(profile) else {
            warn!(
                "[usd-bevy] {} NurbsSurface quality change produced no samples — mesh left as it was \
                 (check the control net / knot vectors)",
                name.map(|n| n.as_str().to_string()).unwrap_or_default()
            );
            continue;
        };
        if shared {
            handle.0 = meshes.add(mesh);
            commands
                .entity(entity)
                .try_remove::<lunco_render::SharedMeshAsset>();
            continue;
        }
        let Some(mut slot) = meshes.get_mut(&handle.0) else {
            continue;
        };
        *slot = mesh;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nurbs_profile(
        samples: usize,
        minimum: usize,
        maximum: usize,
    ) -> lunco_render::RenderQualityProfile {
        lunco_render::RenderQualityProfile {
            nurbs_surface_samples_per_control_span: samples,
            nurbs_surface_minimum_subdivisions: minimum,
            nurbs_surface_maximum_subdivisions: maximum,
            ..Default::default()
        }
    }

    /// The dish the lander actually ships, regenerated from its parameters, must
    /// reproduce the control net that was hand-authored for it. This is the
    /// "identical unless a parameter changed" guarantee, as a number.
    ///
    /// It also pins the AUTHORING CONVENTION: control points sit directly on the
    /// profile at `s = i / (rings - 1)`. The authored dish matches that to 3
    /// decimals, which is how the convention was recovered in the first place.
    #[test]
    fn paraboloid_lathe_reproduces_the_authored_dish_net() {
        let lathe = UsdLathe {
            profile: LatheProfile::Paraboloid {
                apex_radius: 0.02,
                rim_radius: 0.58,
                focal_length: 0.35,
            },
            rings: 4,
            v_order: 3,
            left_handed: false,
        };
        let s = lathe.surface().expect("valid lathe");
        assert_eq!(s.u_count, 9);
        assert_eq!(s.v_count, 4);
        assert_eq!(s.points.len(), 36);

        // The authored rings, (r, y): the numbers that were in the .usda.
        let want = [(0.02, 0.0), (0.20, 0.03), (0.40, 0.11), (0.58, 0.24)];
        for (ring, (wr, wy)) in want.iter().enumerate() {
            let p = s.points[ring * 9]; // the (r, y, 0) point of each ring
            assert!(
                (p[0] - wr).abs() < 0.01,
                "ring {ring} radius {} != authored {wr}",
                p[0]
            );
            assert!(
                (p[1] - wy).abs() < 0.01,
                "ring {ring} height {} != authored {wy}",
                p[1]
            );
        }
    }

    /// The reflector must be lit on its intended concave face. This checks the
    /// actual tessellation contract rather than a screenshot: every
    /// non-degenerate triangle points along the sampled NURBS normal. Reversing
    /// either the index order or the normal convention makes this fail before a
    /// double-sided material can turn the dish black at runtime.
    #[test]
    fn paraboloid_mesh_winding_agrees_with_its_normals() {
        let surface = UsdLathe {
            profile: LatheProfile::Paraboloid {
                apex_radius: 0.02,
                rim_radius: 0.58,
                focal_length: 0.35,
            },
            rings: 4,
            v_order: 3,
            left_handed: false,
        }
        .surface()
        .expect("valid lathe");
        let mesh = surface
            .mesh(nurbs_profile(6, 8, 128))
            .expect("valid reflector mesh");
        let positions = mesh
            .attribute(Mesh::ATTRIBUTE_POSITION)
            .and_then(|attribute| attribute.as_float3())
            .expect("reflector positions");
        let normals = mesh
            .attribute(Mesh::ATTRIBUTE_NORMAL)
            .and_then(|attribute| attribute.as_float3())
            .expect("reflector normals");
        let Some(bevy_mesh::Indices::U32(indices)) = mesh.indices() else {
            panic!("reflector must use u32 indices");
        };

        let mut checked = 0;
        for triangle in indices.chunks_exact(3) {
            // `chunks_exact(3)` yields `&[u32]`, not `[u32; 3]` — destructure the
            // slice, don't `map` it.
            let &[a, b, c] = triangle else {
                unreachable!("chunks_exact(3) yields exactly three indices")
            };
            let (a, b, c) = (a as usize, b as usize, c as usize);
            let geometric = (Vec3::from(positions[b]) - Vec3::from(positions[a]))
                .cross(Vec3::from(positions[c]) - Vec3::from(positions[a]));
            if geometric.length_squared() < 1e-10 {
                continue;
            }
            let sampled = Vec3::from(normals[a]) + Vec3::from(normals[b]) + Vec3::from(normals[c]);
            assert!(
                geometric.dot(sampled) > 0.0,
                "triangle {triangle:?} is wound against its sampled normal"
            );
            checked += 1;
        }
        assert!(checked > 100, "expected the full reflector tessellation");
    }

    #[test]
    fn mesh_density_follows_graphics_quality_settings() {
        let surface = UsdLathe {
            profile: LatheProfile::Paraboloid {
                apex_radius: 0.02,
                rim_radius: 0.58,
                focal_length: 0.35,
            },
            rings: 4,
            v_order: 3,
            left_handed: false,
        }
        .surface()
        .expect("valid lathe");
        let low = surface
            .mesh(nurbs_profile(3, 6, 64))
            .expect("low-quality reflector mesh");
        let high = surface
            .mesh(nurbs_profile(10, 12, 256))
            .expect("high-quality reflector mesh");
        assert!(
            high.count_vertices() > low.count_vertices(),
            "graphics quality must control NURBS tessellation density"
        );
    }

    /// The bell's control net must be exactly what `BellNozzle.mo` says it is.
    /// `r_station_1` / `r_station_2` are defined at s = 1/3 and 2/3, so with the
    /// default 4 rings they ARE control points 1 and 2 — the model and the drawn
    /// surface agree by construction, which is what the whole conversion buys.
    #[test]
    fn bell_lathe_matches_the_modelica_station_radii() {
        let (throat, exit, contour) = (0.35f32, 1.35f32, 0.55f32);
        let lathe = UsdLathe {
            profile: LatheProfile::Bell {
                throat_radius: throat,
                exit_radius: exit,
                length: 1.90,
                contour,
            },
            rings: 4,
            v_order: 3,
            left_handed: false,
        };
        let s = lathe.surface().expect("valid lathe");
        for (ring, station) in [(1usize, 1.0f32 / 3.0), (2, 2.0 / 3.0)] {
            // Verbatim `r_station_N = throat + (exit - throat) * (N/3)^contour`.
            let want = throat + (exit - throat) * station.powf(contour);
            let got = s.points[ring * 9][0];
            assert!(
                (got - want).abs() < 1e-5,
                "ring {ring} radius {got} != model station {want}"
            );
        }
        // Throat and exit are interpolated exactly (clamped knots), so the two
        // numbers a nozzle is actually named by are not approximations.
        assert!((s.points[0][0] - throat).abs() < 1e-6, "throat ring");
        assert!((s.points[27][0] - exit).abs() < 1e-6, "exit ring");
    }

    /// THE constraint. The generated u-direction must be an EXACT circle, not a
    /// polygon: every sampled point on a ring sits at the ring's radius, including
    /// at the 45° diagonals where an unweighted net bulges outward by ~7%.
    ///
    /// This is what keeps the exit rim and the dish edge round, and it is the one
    /// property that a "simpler" hand-rolled lathe would quietly lose.
    #[test]
    fn generated_rings_are_exact_circles_not_polygons() {
        let lathe = UsdLathe {
            profile: LatheProfile::Bell {
                throat_radius: 0.35,
                exit_radius: 1.35,
                length: 1.90,
                contour: 0.55,
            },
            rings: 4,
            v_order: 3,
            left_handed: false,
        };
        let s = lathe.surface().expect("valid lathe");
        let grid = lunco_usd_geometry::nurbs::sample_nurbs_patch(
            &s.points,
            &s.weights,
            s.u_count as usize,
            s.v_count as usize,
            s.u_order as usize,
            s.v_order as usize,
            &s.u_knots,
            &s.v_knots,
            64,
            8,
        );
        assert!(!grid.is_empty(), "generated net must evaluate");

        // The exit plane (v = 1) is interpolated, so its radius is known exactly.
        // `uv[1]` is `f32`, whose ULP at 1.0 is ~6e-8, so a `1e-9` epsilon rounds
        // to exactly 1.0 and would exclude the endpoint row it means to select.
        // `1e-4` is far below the previous v-row (0.875) and safely above f32 noise.
        let mut checked = 0;
        for smp in grid.iter().filter(|g| g.uv[1] > 1.0 - 1e-4) {
            let r = (smp.position[0].powi(2) + smp.position[2].powi(2)).sqrt();
            assert!(
                (r - 1.35).abs() < 1e-4,
                "exit rim radius {r} != 1.35 at u = {} — the rational weights are gone \
                 and the rim is a polygon",
                smp.uv[0]
            );
            checked += 1;
        }
        assert!(checked > 32, "expected a full exit ring, got {checked}");
    }

    /// Changing a parameter must actually move the surface — the test that would
    /// fail if `relathe_changed` were wired to a net that never regenerates.
    #[test]
    fn changing_a_parameter_changes_the_net() {
        let mut lathe = UsdLathe {
            profile: LatheProfile::Bell {
                throat_radius: 0.35,
                exit_radius: 1.35,
                length: 1.90,
                contour: 0.55,
            },
            rings: 4,
            v_order: 3,
            left_handed: false,
        };
        let before = lathe.surface().expect("valid lathe");
        if let LatheProfile::Bell {
            ref mut exit_radius,
            ..
        } = lathe.profile
        {
            *exit_radius = 2.0;
        }
        let after = lathe.surface().expect("valid lathe");
        assert_ne!(before, after, "a changed parameter must change the net");
        assert!((after.points[27][0] - 2.0).abs() < 1e-6, "new exit radius");
        // ...and the untouched end must NOT have moved.
        assert!(
            (after.points[0][0] - 0.35).abs() < 1e-6,
            "throat is unchanged"
        );
    }

    /// Invalid reflected/script parameters are refused rather than normalized into
    /// a different surface. The last valid ECS mesh remains authoritative.
    #[test]
    fn degenerate_parameters_do_not_produce_nan_points() {
        for profile in [
            LatheProfile::Bell {
                throat_radius: 0.0,
                exit_radius: 0.0,
                length: 0.0,
                contour: 0.0,
            },
            LatheProfile::Paraboloid {
                apex_radius: 0.0,
                rim_radius: 0.0,
                focal_length: 0.0,
            },
        ] {
            let surface = UsdLathe {
                profile,
                rings: 4,
                v_order: 3,
                left_handed: false,
            }
            .surface();
            assert!(
                surface.is_none(),
                "invalid lathe parameters must be refused"
            );
        }
        let valid_profile = LatheProfile::Bell {
            throat_radius: 0.35,
            exit_radius: 1.35,
            length: 1.9,
            contour: 0.55,
        };
        assert!(
            (UsdLathe {
                profile: valid_profile.clone(),
                rings: 1,
                v_order: 2,
                left_handed: false,
            })
            .surface()
            .is_none()
        );
        assert!(
            (UsdLathe {
                profile: valid_profile,
                rings: 4,
                v_order: 5,
                left_handed: false,
            })
            .surface()
            .is_none()
        );
    }
}
