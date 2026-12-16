# 60 — Curvature, Elevation and Gravity

> Status: Design · Audience: contributors on terrain curvature and gravity
>
> The terrain contract is implemented and measured; the gravity work remains
> design-stage.

Companion to [`57-dem-georeferencing.md`](57-dem-georeferencing.md) (where a
raster's extent comes from) and
[`59-georeferenced-rasters-as-assets.md`](59-georeferenced-rasters-as-assets.md).

## 1. Curvature and terrain ownership

`BodyCurvature::apply` (`lunco-terrain-core/src/modifier.rs`) folds the
tangent-plane DEM onto the body sphere. Its authoritative height is:

```rust
h_in + sag
```

The DEM asset and retained cropped base grid stay unchanged. The shared local
oracle applies body curvature and the authored terrain layers, but keeps every
sample inside the crop faithful to that composed DEM surface. A site handoff
uses only its installed cropped DEM.
For rendering, the active crop's border datum sets the visible globe shell
radius; the celestial body's canonical radius and all physical state remain
unchanged. The visual globe handoff starts at the exact crop boundary and uses a
generated exterior collar to meet that datum-aligned sphere. DEM meshes,
terrain queries, and colliders inside the crop retain the same composed
surface; the raw DEM grid is never rewritten.
The collar reads cropped map images from the DEM prim and takes appearance from
the body's USD-selected `UsdShade` material. A shader that accepts the local
maps declares the same `info:wesl:interface` and WESL `//!@interface`
`lunco.lunar-surface-continuation.v1` contract. The runtime adds only local DEM
map roles and visual crop parameters to a clone of the body's `ShaderLook`; USD
continues to own both shader asset paths. The required Rhai action policy admits
only compatible reflected interfaces; invalid interfaces hold simulation and
keep the collar hidden. The compositor owns DEM collar visibility, and globe
cutout admission consumes its material-ready visibility. `RunLint` checks the
live USD declaration against the reflected WESL source.

The render shell closes the finite crop; it does not describe measured terrain
outside it. One collar width is sized from the largest measured edge relief and
outward slope continuation over the crop's posting spacing. Every side uses
that width. The exterior shoulder continues the measured slope over one
posting, then multiplies cubic fades along the two exterior axes to reach the
sphere over at least one full crop width. The fade and its first derivative are
continuous across corner diagonals and vanish at every outer rectangle edge.
This preserves the horizontal scale of broad landforms instead of compressing
them into an artificial perimeter rim. Larger relief can increase that width
to retain the 0.60 relief-grade sizing bound. Exterior relief and gradients use
periodic binomial scales prepared once by `lunco-celestial-spatial` in the
handoff worker. After the first posting, the filter footprint grows as
`(distance - posting)^2 / distance`, spreading each boundary feature laterally
as it relaxes. Shape-preserving Hermite interpolation across the retained scales
keeps height and scale derivatives continuous without introducing overshoot.
Mesh sampling uses adjacent levels without per-vertex filtering or per-frame
smoothing. The bounded radial tessellation uses the product fade's
corner curvature bound to retain half-posting interpolation accuracy. DEM
appearance remains visibly distinct. The sizing bound
is not a measured terrain slope limit and does not depend on Sun or camera position.
Interior DEM samples, mission queries, and colliders are never feathered or altered.
Continuation filtering and fade derivatives are geometry math owned by
`lunco-celestial-spatial`, prepared on its bounded handoff worker and consumed
by the shared visual/contact mesh. They introduce no selection policy or hook.
The existing typed Rhai admission hook retains material readiness decisions.
The `terrain_surface_continuation.rhai` production gate compares native collar
and DEM morph vertices against the mission height queries, including negative
boundary and width validators. Pure corner derivatives and filtering are tested
at the geometry owner.

Each Twin derives its shell datum, posting spacing, measured relief envelope,
and collar geometry from its own crop. No body-wide raster, download, or
Apollo-specific identity is part of this contract.

The handoff is parameterized by the active crop's georeference, grid spacing,
border datum, and measured boundary profile; it has no site or Twin identity
special case. The current globe owner accepts one built crop per body. If
multiple crops target that same body, it reports the ambiguous input and omits
the handoff rather than choosing one by size or load order.

The update order keeps the simulation input separate from visual handoff work:
USD terrain projection publishes georeferencing, celestial curvature is
published before `TerrainSurfaceSet::Build`, and deferred commands are applied
before the build captures its oracle inputs. `CelestialScenePlugin` composes
the DEM-to-globe handoff in every World that places the scene, after
`CelestialEpochSet`: the window World cuts its globe tiles with it and the
simulation World joins its globe colliders to it. Appearance adoption and globe
LOD run in `RuntimeCycleSet::Visualization`, after terrain builds and UI
commands. The
material continuation hook reacts to handoff, map, look, and source-reflection
changes; it does no per-frame Rhai polling. It also observes the continuation's
own deferred look update: rebinding an already-ready cached material can retain
`ShaderLookReady`, so readiness alone cannot wake visibility admission. The globe
cutout becomes drawable only with the matching admitted continuation.
Raster loading and tile mesh generation run asynchronously. Visualization keeps
at most one keyed collar preparation per globe, polls without waiting, rejects
stale results, and installs a current handoff. Completed globe meshes retain their stable coarse-to-fine
commit order under per-frame count and byte budgets. Worker completion timing
can change when a visual handoff or tile appears, but it cannot change the
derived surface or simulation state.

The globe cutout and local terrain use the same orthographic tangent chart.
One rectangular collar mesh is prepared asynchronously: its inner ring matches
the measured square crop boundary and each outer side reaches the shared extent on
the analytic sphere. Globe triangles are clipped against that same rectangle.
Radial interpolation resolves the one-posting continuation and bounds cubic
fade error to half a posting. The inner ring retains the crop's exact posting
lattice through the one-posting slope continuation. Exterior rings then reduce sampling density toward a
sphere boundary with at least 32 segments per side. Additional outer samples
bound sphere-chord error to one quarter of the measured posting spacing.
The cutout and collar share the same orthographic rectangle; clipped boundary
samples retain both chart coordinates. Material fade uses the same shared
width and reaches zero at every outer edge. The boundary signal is
read once from the immutable perimeter, with one sample per corner.
A local, camera-independent LOD floor refines only the
band between the crop and the outer cutout, with tile size derived from the
handoff footprint. The rest of the globe keeps camera-driven LOD independent of
DEM posting density, and no tile duplicates the collar geometry. The collar is
visual closure only; physics and terrain queries stay bounded to the DEM crop.

The visible shell radius changes with the active crop datum, while celestial
placement, gravity, terrain queries, and physics retain the canonical body
radius. The shell is a visualization approximation where no surrounding DEM is
available. DEM registration, reference radius, and height units remain part of
the geometry contract, not shader settings.

### Authoring guidance

The DEM asset and retained crop are preserved; a Twin needs only the cropped
DEM used by its terrain. The exterior render collar connects its exact square
perimeter to side-specific extents on the global sphere without changing
terrain heights in the crop.
Do not place scene-owned terrain content
outside the measured local raster unless a separate authored source provides
it. A non-DEM site
must explicitly mark its standard, ENU-aligned finite Plane with
`lunco:terrain:surfaceRole = "flat-site"`; the same handoff then derives the
finite footprint from `UsdGeomPlane` width/length and its authored xform. Ramps and
other terrain-tagged solids are not implicitly treated as the site datum.
Missing, ambiguous, rotated, or non-square flat-site geometry is a runtime
contract error.

## 2. Gravity must follow the curved ground

**Not yet implemented — the substantive item on this page.**

Once the ground curves onto the body sphere, a single world-space "down" is wrong
by construction. Gravity is currently a constant vector; on a curved patch the
true direction is the local radial (from the body centre through the point), which
diverges from the patch's tangent-plane `−Y` as you move away from the site origin.

At the Moon's radius the divergence is `d / R` in radians:

| distance from site origin | tilt vs tangent-plane down |
|---|---|
| 1 km | ≈ 0.033° |
| 8 km | ≈ 0.26° |
| 50 km | ≈ 1.65° |

Negligible for a 1 km traverse, and NOT negligible for the long-range and orbital
work this engine also does — a vehicle 50 km downrange experiences gravity 1.65°
off from what the solver applies, which integrates into a steady lateral drift.

Consequences to work through before implementing:

- **Consistency with the surface.** `BodyCurvature` already curves the ground. If
  gravity stays planar, "downhill" and "down" disagree by the same angle, so a
  parked vehicle creeps and a slope reads as steeper or shallower than it drives.
  Whatever the curvature fold does, gravity must use the SAME body centre and
  radius, from the same resource, or the two go out of step silently.
- **Where it belongs.** Gravity is environment/domain state, not core — see the
  standing rule that domain config never moves into `lunco-core`. A radial gravity
  field is a property of the anchored body, so it belongs beside
  `TerrainBodyCurvature`, sharing its `radius_m`.
- **Cost.** Per-body radial gravity is a normalize per body per tick. Cheap, but it
  must not be recomputed per contact.
- **Orbital regime.** Radial gravity toward one body is still wrong for n-body and
  for anything already integrating its own ephemeris. This must be opt-in per
  scene, exactly as celestial is, and must not silently override a scene that owns
  its own dynamics.
- **Rollback/prediction.** Gravity direction becomes position-dependent, so it must
  be derived identically on client and server or predicted bodies will diverge.

## 3. Static visual path

`lunco:layer:lodViz = false` selects a static mesh instead of streamed LOD tiles —
The path now keeps the cropped native DEM as the authoritative oracle and static
heightfield collider, then derives the optional visual mesh from that oracle. An
authored `targetRes` can reduce only the visual mesh; it cannot move the query or
physics surface onto a lossy grid. The regression is covered by
`terrain::visual_product_tests::target_resolution_changes_only_the_static_visual_product`.

### Automatic lunar DEM site registration

USD celestial projection admits a scene frame from explicit root anchor fields,
otherwise from the single DEM terrain's anchor fields when the composed stage
contains the Moon. Omitted latitude, longitude, and anchor height mean zero;
omitted body means Moon (301). Invalid coordinates or ambiguous DEM ownership
refuse the derived anchor. The terrain stays inside that ENU scene frame; it
must not acquire a second geodetic placement. The existing revision-driven
handoff worker and material compositor then admit the exterior automatically.
Multiple active crops per body remain an explicit unsupported cardinality.
