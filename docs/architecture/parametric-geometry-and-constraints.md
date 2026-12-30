# Parametric geometry and assembly constraints

> Status: Active · Audience: authors of geometry tools, SysML constraints and Twins

Dimensions have one source. A component is built from the typed SysML model by a Rhai
recipe and stored as standard USD. Do not copy a dimension into Rust, Rhai, Modelica or
custom USD metadata.

| Concern | Owner |
|---|---|
| Dimensions, units, datums, relations (`constraint def`) | SysML |
| Construction recipe, choice of relations, acceptance | Rhai |
| Geometry kernels and `f64` math | Rust (`lunco-geometry-core`) |
| Coupled solve | Modelica |
| Hierarchy, transforms, meshes, looks | USD, written through a reviewed Editor plan |

A USD physics joint is a runtime mechanism, not a design-time mate. A mesh that renders
is no evidence of strength, collision or flight readiness.

## Geometry operations

| Operation | Rhai | USD operation |
|---|---|---|
| Revolve a closed `(radius, height)` profile | `revolve_profile(profile, axis, segments)` | `RevolveProfileMesh` |
| Extrude a convex profile | `extrude_profile(profile, depth, plane)` | `ExtrudeProfileMesh` |
| Tapered beam | none | `TaperedBeamMesh` |

They return points, faces and outward normals, and are written as ordinary
`UsdGeomMesh`. Invalid radii, open or self-crossing profiles, and zero or non-finite
directions are rejected before the document changes. This is not a CAD kernel.
`LunCoLatheAPI` is a separate generator for named bell and dish shapes; do not use it
for vehicle dimensions.

### Revolved profile shading

`RevolveProfileMesh.axis` is a required, non-zero local direction, and profile heights
run along it. `normal_crease_angle_deg` smooths normals between faces up to that angle
(0 to 180; 0 is flat). It never changes positions or collision geometry. Check with
`scripting/tests/test_spatial_geometry.rhai`, verdict `SPATIAL_GEOMETRY`, started with
`RunScenarioAsset` so that it gets the scenario execution budget.

## Relations and solving

Place parts directly when one anchor fixes them, with `spatial_relations`:

```rhai
let leg_pose = spatial_relations::coincident(bus_mount_world, leg_mount_local);
let foot_station = spatial_relations::point_on_axis(strut_frame, local_axis, half_length);
```

It also offers fixed offsets, translation-only coincidence, and residuals in metres and
radians.

For coupled relations, `sysml_modelica_constraints.rhai` takes several
`CoincidentPointTranslation` relations between one moving and one fixed owner. It
generates a Modelica model from the SysML expression, solves it once in the background
and returns residuals with the source identity. Three equations anchor the translation;
the others are closure checks. The result is a dry placement plan for the Editor. It
never writes USD by itself.

## Not built

- Rotation in the coupled solve, and further relation families such as axis alignment,
  length, symmetry and clearance.
- A rank or degrees-of-freedom report. Do not present a count of relations as a rank.
- Best-fit placement of overdetermined relations.
- Swept or lofted sections with given section frames.
- Mesh-integrity evidence: closed edges, winding, volume.

Do not add a CAD language, a custom USD schema for parameters, or a Rust wrapper around
vector arithmetic.
