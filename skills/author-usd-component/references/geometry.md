# Geometry

Read this for Mesh, NURBS, trim curves, curves, instancing or revolved profiles.

## Mesh

- Output is unindexed triangles. N-gons are fan-triangulated: author convex faces
  or triangulate yourself.
- `orientation = "leftHanded"` flips the winding; the default is right-handed.
- Malformed topology draws no mesh at all.
- **Interpolation comes from array length only.** A length equal to `points` is
  per vertex; equal to `faceVertexIndices` is per corner; any other length is
  ignored silently, so `uniform` and `constant` values vanish.
- UVs come only from `primvars:st`. Bare `st` and `primvars:st0` are not read.
  A mesh without them draws no texture, and a shader of its own must guard
  `in.uv` with `@if(VERTEX_UVS_A)`.
  `st = (0, 0)` is the lower-left corner of the picture; do not flip `t`.
- `primvars:normals` wins over `normals`; without either, normals are flat.
  Nothing is smoothed.
- `subdivisionScheme` is not applied: `catmullClark` draws its control cage.

From Rhai, keep arrays numeric and use
`assembly_builder::mesh_points_update_plan` (points),
`mesh_geometry_update_plan` (points and topology) and
`mesh_surface_attributes_plan` (normals and UVs; `()` omits one). Apply them in
one batch with the geometry. Do not build USD array strings by hand.

## NurbsPatch

```usda
def NurbsPatch "Wall" {
    int uVertexCount = 9
    int vVertexCount = 2
    int uOrder = 3                      # default is 4 if unauthored
    int vOrder = 2
    double[] uKnots = [0,0,0,1,1,2,2,3,3,4,4,4]
    double[] vKnots = [0,0,1,1]
    point3f[] points = [ ... ]          # v-major: v rows of u points
    double[] pointWeights = [ ... ]     # omit ⇒ all 1 ⇒ polynomial, not rational
}
```

- Point order is `index = iv * uVertexCount + iu`; weights use the same index.
- `uRange` and `vRange` are not read. The span is
  `[uKnots[uOrder-1], uKnots[uVertexCount]]`.
- **Without `pointWeights` a circle has the wrong shape.** It needs rational
  weights `1, cos45, 1, cos45, …`; without them it bulges about 6 % at the
  diagonals.
- Display tessellation follows the Graphics quality profile, not USD.
- A degenerate row, such as a dome apex, gets a `+Y` normal.
- Every rejected patch logs the reason (`NurbsPatch skipped: …`).

## Trim curves: real holes

```usda
int[] trimCurve:counts = [1]           # curves per loop
int[] trimCurve:orders = [2]           # 2 = linear = a polyline
int[] trimCurve:vertexCounts = [16]
double[] trimCurve:knots = [0,0,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,15]
double3[] trimCurve:points = [ (u, v, w), ... ]   # homogeneous 2D
```

- Points are homogeneous: the position is `(x/w, y/w)`.
- Coordinates are in the raw parameter space of the knots. They are neither
  normalized nor converted.
- Winding does not matter: classification is even-odd, with the domain rectangle
  as the outer loop.
- Parameter space is not metric. On a cylinder `u` runs around and `v` runs up,
  and a rational arc is not uniform: at a quarter of a 90° span the true angle is
  21.598°, not 22.5°. Compute the loop; do not draw a circle in `u, v`.
- A trim failure draws the patch **untrimmed** with a warning. A missing hole is
  a log line.
- A trimmed surface has no side walls. Author a ruled surface between the two
  loops for the wall thickness.

## Curves

`widths` is required; without it there is no mesh. That is what keeps a camera
rail from becoming a pipe. A cubic `BasisCurves` accepts the `bezier` and
`catmullRom` bases; `bspline` is refused.

## Instancing

`UsdGeomPointInstancer` supports static, directly renderable Gprim prototypes
with `prototypes`, `protoIndices`, `positions`, and optional
`orientations`/`orientationsf`, `scales`, `ids`, `invisibleIds`. Time-sampled
arrays, animated prototypes and prototype subtrees are refused visibly.
`instanceable = true`, `Points` and `GeomSubset` are not supported.

## Parts drawn together

Author the parts as separate prims; the renderer draws still, opaque, untextured
parts of one body [as one piece](../../../docs/architecture/50-usd-driven-visuals.md#parts-drawn-together--luncodrawmerge).
Do not join meshes by hand for speed. `LunCoDrawAPI` with `lunco:draw:merge` is
for the exception.

## Revolved profiles

`RevolveProfileMesh.axis` is a nonzero local direction; profile heights follow
it. Use the component's own frame instead of rotating the entity afterwards. The
Rhai kernel call is `revolve_profile(profile, vec3(0.0, 1.0, 0.0), segments)`.

`normal_crease_angle_deg` is zero for flat shading; a positive angle smooths
corners below that crease and keeps sharper rims. It changes normals only. Do not
add geometry to hide flat shading.

## Collision from this geometry

See [Colliders and proxies](../../author-usd-physics/references/colliders-and-proxies.md),
including the NURBS proxy.
