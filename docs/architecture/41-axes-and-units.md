# 41 — Axes and Units (coordinate + unit conversion boundary)

> Status: Active · Audience: contributors importing/exporting coordinates & units
>
> External tools disagree on **up-axis** and **units**; LunCoSim must not.
> The engine runs in **one fixed canonical frame** (spec 009: f64, Y-up, RH,
> −Z-forward, SI). Any external representation (USD, glTF, Blender, Isaac, ROS)
> is converted **once, at the importer**. Internal code never branches on
> convention.

## As built — the USD spoke (`lunco-usd-data/src/units.rs`)

The mandate above is **honoured for USD geometry and transforms**. Two types:

| Type | What it is |
|---|---|
| **`StageMetrics`** | the stage's declared convention — `meters_per_unit: f64` + `up_axis: UpAxis::{Y,Z}` — read from the pseudo-root metadata by the `StageMetrics::from_reader` adapter or native `StageMetrics::from_stage`. This is the **only** place `upAxis` / `metersPerUnit` are interpreted; runtime reads also admit only kilogram mass units. |
| **`ConventionTransform`** | the precomputed stage→canonical **similarity** `S = k·Q` (uniform scale `k = metersPerUnit`, rotation `Q` = identity for Y-up, `Rx(−90°)` for Z-up). Built solely by `ConventionTransform::from_stage_metrics`. `#[must_use]`. |

**The conversion is baked into the shared decoders, not applied to a root
entity** (see *Boundary discipline* below). Every consumer — the visual sync,
`lunco-usd-avian`'s colliders, the gizmo — goes through these decoders:

| decoder | conversion applied |
|---|---|
| `local_transform_at` (→ `read_transform_from_usd`, the mount/footprint walks) | `ConventionTransform::local_transform` |
| `read_shape_dims` | `ConventionTransform::length` on every dimension |
| `build_usd_mesh` / `read_usd_mesh_indexed` | `point` on positions, `dir` on normals |
| the `axis` token of a `Cylinder`/`Cone`/`Capsule`/`Plane` | `ConventionTransform::orient` |
| the animation sampler's translate/rotate/scale channels | `point` / `rotation` / `scale_vec` (conjugation is separable across the three, so per-channel agrees exactly with the whole-transform conversion) |

Primitive collision geometry follows the same typed axis conversion as the
visual projection. A finite `UsdGeomPlane` keeps its authored dimensions, has no
invented thickness, and maps width/length onto the schema-defined perpendicular
axes before rotating its XZ surface onto the authored normal. This matters for
axis X, where width and length exchange local mesh directions. Mesh approximation
tokens are read as the schema's typed enum; collider modes without a faithful
Avian projection fail explicitly.

**Why *conjugation*, not a left-multiply.** For a prim chain
`W = L₁·L₂·…·Lₙ` acting on local geometry `p`, the canonical world position is
`S·W·p`. Rewriting:

```text
S·L₁·L₂·…·Lₙ·p  =  (S·L₁·S⁻¹)(S·L₂·S⁻¹)…(S·Lₙ·S⁻¹) · S·p
```

⇒ conjugate **every local transform** (`Lᵢ' = S·Lᵢ·S⁻¹`) **and** convert the
leaf geometry (`p' = S·p`). Both, not either — which is exactly why the decoders
convert transforms *and* points/dims. Conjugation is what lets each level of the
hierarchy be converted independently, with no knowledge of its parents.

`Q` is either the identity or a ±90° axis swap (USD defines only `upAxis` `Y`/`Z`),
so the signed components of `Q·s` are an exact axis permutation for a
non-uniform scale. It would **not** remain a diagonal scale for an arbitrary
rotation — that is why `Q` is derived from a two-valued token and never from
free-form data.

**Failure behaviour is loud, never silent.** An `upAxis` that is neither `Y` nor
`Z`, a non-finite/non-positive `metersPerUnit`, or an authored
`kilogramsPerUnit` other than `1.0`, rejects runtime USD projection at the importer
boundary. Omitted mass units use the standard kilogram default. Prepared plans
retain all three metadata fields and validate the convention before publication.
The existing primary-stage load-failure owner reports the rejected stage; no
physical body can be admitted from it. A live document rebuild validates its
replacement convention before replacing the canonical stage. Failure preserves
the admitted entities, raises `usd-stage-projection-reset`, and holds simulation
until scene retirement. Authoring a valid non-SI interchange document remains
permitted; runtime admission owns its supported-unit restriction.
There is no canonical-value substitution for malformed
metadata. A *supported but non-canonical* stage logs a one-shot warning naming
what is being converted.

Canonical scene content uses `upAxis="Y", metersPerUnit=1`, so
`ConventionTransform::is_identity()` lets the hot decoders return directly.
Import fixtures exercise Z-up and centimetre stages, identity stages, and
conjugated transform chains.

### Save: the same map, backwards, at one seam

Every read-side conversion has a `stage_*` counterpart applying `S⁻¹ = (1/k)·Q⁻¹`,
and they are applied inside `UsdDocument::apply` — the single dispatch path every
editor, the API, MCP and scripts already funnel through. The invariant is worth
stating plainly:

> **A `UsdOp`'s spatial values are always canonical. Stage frame exists only
> inside the layer.**

The document resolves that frame from its native composed authoring stage
through `StageMetrics::from_stage`. Native metadata errors reject the edit.
Runtime and view layers inherit the scene's pseudo-root metrics; reading an isolated overlay
can substitute USD's centimetre default and move a transient presentation prim
100× away from its authored points.

That is what makes an op *portable*: the same journalled edit replays correctly
against a centimetre stage and a metre one. It also means the conversion belongs
at the boundary rather than at the dozen producers, each of which would otherwise
have to remember — and one forgotten producer is a silently corrupt file.

Both directions are converted at that seam. The forward path converts before
authoring; the INVERSE op converts the value it reads back out of the layer. The
second half is easy to miss: an undo op built from a raw layer read carries
stage-frame numbers, so on a centimetre stage undo would put the prim 100× away.

Three kinds of value, three mechanisms:

| Value | How the frame is known |
|---|---|
| `xformOp:translate` / `rotateXYZ` | the op itself is spatial by definition |
| `point3f`, `vector3f`, `normal3f`, `quatf`… | the USD **type role** — `point3f` and `color3f` are the same `Vec3f` once decoded, and only the type says which one scales |
| `radius`, `height`, `focalLength`… | the **schema**, via the registry's `(schema, property)` key — USD has no role type for a scalar length |

The scalar case carries a factor, not a flag: `UsdGeomCamera` defines focal
length and apertures in *tenths* of a world unit, so "this is a length" alone
would still author them 10× wrong.

Anything unannotated is left alone. Under-reach misplaces a value; over-reach
destroys one, so conversion is opt-in per declaration.

`UsdOp::SetTimeSample` uses the same conversion as a default value.

## Why one conversion at the importer

LunCoSim is a single-world engine (Bevy + `big_space`), so it follows glTF,
Unreal and Unity: one fixed internal convention, converted once per format at the
importer. USD itself only *declares* `metersPerUnit` and `upAxis`; the reader
must adapt. The alternative, tagging every value with its frame and converting
lazily (ROS tf2, PROJ), solves a different problem: the robot's own moving
frames, which are internal and already canonical SI.

Rules that follow:

1. Internal code never branches on convention.
2. The source keeps its declared convention, so save round-trips.
3. Values are plain SI `f64`. There are no unit types (`uom`, phantom types) in
   engine code; dimensional factors live only in the boundary accessors.
4. The guard is a round-trip test, not the type system: load a Z-up/centimetre
   fixture and assert SI Y-up out; save, reload, and assert identity.

## Canonical frame

Per [`009-coordinate-frame-tree`](../../specs/009-coordinate-frame-tree/spec.md):
**f64, Y-up, right-handed, −Z-forward, SI (metre, kilogram, second, radian)**,
the Link-Joint TF tree, `big_space` floating origin. Nothing inside the engine
deviates from this.

USD is the interchange hub: Blender and Isaac Sim arrive through USD, so the only
conversion edge is *external document ↔ canonical*.

## Physical mounts and reduced mass

`transform_in_body_frame` composes both USD world matrices in double precision
and returns a scale-free `DTransform` with `DVec3` translation and `DQuat`
rotation. Physical mounts, wheel offsets and reduced mass placements consume
that one canonical path. Actuator descriptions retain double-precision mount
positions and directions through Modelica wrench synthesis; only native force
application and rendering perform their checked backend conversions. Neither
large absolute assembly translations nor large local lever arms are narrowed
while deriving simulation geometry.
At native point-force application, the physics backend validates the relative
lever arm and the resulting native torque as well as the force. A canonical
double-valued mount may be valid for model generation while a requested native
moment is out of range; that request faults visibly and holds physics before
the accumulator changes.
Compound collider walks likewise compose their relative matrices in `f64`,
honour transform-stack resets, and narrow only the final native mount. An
actuator's prim-frame direction crosses the stage convention before its
canonical body-relative rotation.

`lunco-usd-avian` prepares the complete collider and body mass candidate before
inserting `RigidBody`. Standard MassAPI zero sentinels retain automatic ownership.
Omitted density is 1000 kg/m³; an explicit child mass takes precedence over its
density, and an explicit root mass rescales the assembled body. Authored COMs
include world scale. A body without collision volume uses the standard unit mass
and missing-inertia approximation. Invalid authored values or native reciprocals
raise `usd-rigid-body-mass-invalid` with the prim, property, value and failed
invariant before any unsafe native constructor runs.
`BodyMassFromColliders` records automatic ownership independently for mass,
inertia and COM. The complete native components and `NoAuto*` markers protect
validated caches from unchecked native intermediate reconstruction. The checked
owner continues deriving automatic fields directly from cooked f64 shape
properties, including body-world scale. Explicit computed input writers retire
the corresponding automatic field and retain authority over the complete body.

The composed-reader adapter serves both prepared snapshots and live stages.
OpenUSD's maintained `RigidBodyAPI::mass_properties` requires native prim handles
and its own traversal; it cannot consume the prepared reader's admitted collider
set. This adapter reads USD opinions at the existing projection owner; Parry
owns the tensor reduction, mass rescaling and diagonalization.

A `LunCoMassContributionAPI` child in a reduced realization supplies explicit
standard `physics:mass`, `physics:diagonalInertia` and `physics:centerOfMass`.
Its omitted `physics:principalAxes` has the standard identity default. Geometry
cannot derive a missing COM for a part omitted from native rigid-body geometry;
missing or malformed mass facts fault the reduced realization visibly. The
shared suspension carrier authors its zero COM explicitly.

The USD reader converts positive principal magnitudes and principal orientation
through the stage convention. Full and reduced realizations share the same
standard COM reader: the child's composed world scale multiplies its authored
COM once, before the scale-free rigid mount transports it. Transform notices
refresh both the mount and scaled COM, including ancestor-only scale edits.
Mobility transforms the child's complete mass
properties by its body-local mount. Parry's maintained `MassProperties` reduction
owns full tensor rotation, COM transport, parallel-axis cross terms and principal
frame extraction in stable source order. Proxy wheels contribute point mass at
their physical mounts; their independent spin inertia remains with the wheel
integrator. The carrier's explicit mass override or actual prepared
`ComputedMass` joins the same reduction with its authored or prepared tensor
and COM. A collider-massed carrier needs no fabricated mass seed.
Common moment normalization precedes maintained Parry principal extraction,
preserving physical orientation independently of the tensor's units. Native
engineering reads widen the stored inverse before inversion rather than relying
on an overflowing f32 determinant; singular operators remain unavailable.

`lunco-physics::body_mass` checks source contributions and the complete native
candidate before mobility changes mass, inertia or COM.
Nonfinite values, degenerate final inertia and native-range overflow raise
`physics-reduced-mass-invalid` and hold integration. No partial native candidate
is published. The completed mass and tensor become the explicit native owners
(`Mass`/`NoAutoMass`, `AngularInertia`/`NoAutoAngularInertia`) so collider
recomputation cannot discard the reduced children.
`ReducedMassState` retains the independent carrier baseline, original automatic
ownership and admitted ordered contributions. A changed wheel mass, mount or
source topology recomputes from that baseline. Repeated identical edits cannot
double-count a contribution; removing the last source restores the baseline and
its ownership. A settled-source preflight avoids rebuilding the tensor each tick.
Live computed mass, COM and inertia inputs remain complete-body overrides across
refolds and are never added into the cached baseline as new contributions.

## Limits of the conversion

`ConventionTransform` converts lengths, points, directions, rotations, scales,
transforms and joint values. It has **no general mass, stiffness or damping
conversion**. Runtime admission therefore supports only kilogram stages;
authoring keeps a non-kilogram stage for interchange, but it cannot run.
Supporting other `kilogramsPerUnit` values needs one complete conversion of mass,
density, inertia, force and torque caps and drive gains; accepting part of that
contract is invalid.

`UsdRead` still exposes raw reads. The discipline is that only the shared
decoders (`local_transform_at`, `read_shape_dims`, `build_usd_mesh`) and the
document authoring seam handle spatial values raw. The three holes that types
cannot close each have a guard:

1. A boundary author mislabels a reader: round-trip fixtures.
2. A new importer bypasses the boundary: in review, search for `metersPerUnit`,
   `upAxis` and raw spatial attribute names outside `lunco-usd-data` and its
   adapters.
3. A raw value must surface (an unknown attribute): keep it out of spatial code
   and convert it with `canonical_value`, which decides from the USD type name.

## Boundary discipline — bake to canonical at import

- **Import:** the transform is applied to every prim xform and every geometric
  dimension as prims materialize. **A root-only rotation/scale is rejected**: avian colliders, `big_space`, and the
  spec-009 f64 tree all assume SI Y-up, so non-SI must never flow downstream.
  Parenting the import under a scaled/rotated root *looks* right in the viewport
  and is wrong everywhere else.
- **Authoritative source keeps its convention.** The USD document stays in its
  declared metrics — we never rewrite the stage's `upAxis`/`metersPerUnit`. The
  inverse is applied at the `UsdDocument::apply`
  boundary, so an edit authored onto a non-canonical stage is written in that
  stage's own units and a read-modify-write round trip is the identity.
  Schema-declared scalar lengths use the native composed prim type, including
  types contributed by references beneath local overs. Transform edit inverses
  retain the native composed `xformOpOrder`; a sparse authored merge is not an
  edit-context reader.

## Spokes

| Spoke | Convention source | Status |
|---|---|---|
| **USD** | stage metrics: `upAxis`, `metersPerUnit` | built, both directions |
| glTF | fixed Y-up / metres (≈ identity spoke) | not built |
| Blender (live) | Z-up / −Y-fwd / metres, via USD interchange | covered by the USD spoke for a Z-up export; no live link |
| Isaac Sim | USD Z-up + centimetres | covered by the USD spoke |
| ROS / URDF | Z-up / X-fwd / metres (REP-103) | not built |

Tests: `a_non_canonical_stage_is_authored_in_its_own_frame`,
`undo_on_a_non_canonical_stage_restores_the_original_position` and
`a_time_sample_on_a_non_canonical_stage_is_authored_in_its_own_frame`
(`lunco-usd-document`), and `zup_cm_stage_matches_its_canonical_twin`
(`lunco-usd-bevy-scene`).

## Relationship to other specs

- [`009-coordinate-frame-tree`](../../specs/009-coordinate-frame-tree/spec.md) —
  defines the canonical f64 Link-Joint frame this layer targets.
- [`030-usd-scene-integration`](../../specs/030-usd-scene-integration/spec.md) —
  assumes upAxis handling, which this layer delivers, and stiffness/damping
  parity, which it does not.
- [`21-domain-usd.md`](21-domain-usd.md) — scene/stage ownership (Twin → active
  stage → Grid); the USD spoke runs at that document↔world boundary.
- [`40-asset-io.md`](40-asset-io.md) — asset I/O constraints and the wasm-safe I/O layer.
