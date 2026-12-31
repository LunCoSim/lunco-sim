# 60 — Curvature, Elevation and Gravity

> Status: Active · Audience: contributors on terrain curvature and gravity

How a cropped height map meets the globe, and which way gravity points on it. The
raster's position is in [57](57-dem-georeferencing.md).

## 1. Curvature and terrain ownership

`BodyCurvature` (`lunco-terrain-core/src/modifier.rs`) bends the flat height map onto
the body's sphere: height is `h_in + sag`. The raster and the cropped grid are never
rewritten. Meshes, queries and colliders inside the crop all use that one surface.

Every body is a sphere. TODO(backlog): a geoid (Earth) or lunoid (Moon) as the reference
surface would change globe tiles, collar, collision, coordinates and gravity together.

Outside the crop is a generated **collar** that joins the crop edge to the globe. It
closes the picture; it is not measured terrain.

- The crop's border height sets the radius of the *drawn* globe. Placement, gravity and
  physics keep the canonical radius.
- The collar keeps the measured slope for one posting, then fades to the sphere over at
  least one crop width. High relief makes it wider. It does not depend on camera or Sun.
- Globe tiles are cut with the same rectangle and never repeat collar geometry.
- Physics and terrain queries stop at the crop. Do not place scene content outside it
  unless another authored source provides the ground.
- One crop per body is supported. Several crops on one body are reported and get no
  collar.
- Crops need no download, body-wide raster or site-specific code.

**Material.** The collar takes the body's USD material and adds the crop's local maps. A
shader that accepts them declares the interface `lunco.lunar-surface-continuation.v1` in
`info:wesl:interface` and in its WESL source. A mismatch holds the simulation and keeps
the collar hidden; `RunLint` checks both. The globe is cut only when the collar is ready
to draw.

**Timing.** Collar and tiles are prepared by workers, at most one collar per globe, and
stale results are dropped. Completion time changes when a tile appears, never the
surface. `CelestialScenePlugin` runs the join in the window World and the simulation
World.

Gate: `terrain_surface_continuation.rhai`.

### Authoring

- A scene without a height map marks its flat, square, ENU-aligned `Plane` with
  `lunco:terrain:surfaceRole = "flat-site"`. Its width, length and transform give the
  footprint. Ramps and other terrain solids never count as the site.
- A missing, ambiguous, rotated or non-square flat site is an error.

### Automatic lunar site

The scene frame comes from the root's anchor fields. Without them, it comes from the
single DEM terrain, when the stage contains the Moon. Omitted latitude, longitude and
height mean zero; an omitted body means the Moon (301). Invalid coordinates or several
DEM owners are refused. The terrain stays inside that frame; do not give it a second
geodetic placement.

## 2. Gravity must follow the curved ground

A scene with a site anchor uses `Gravity::Surface`. Each body then gets the point-mass
field of the celestial body it stands on, `GM/r²` towards its centre, from its own
position. The authored `UsdPhysicsScene` vector is not used there: it is expressed in
the stage frame and would pull a level pad sideways.

A scene without a site anchor uses `Gravity::Flat` with the authored vector. That is
correct only near the origin. The error of a constant "down" on the Moon is `d / R`:

| Distance from the origin | Error |
|---|---|
| 1 km | 0.033° |
| 8 km | 0.26° |
| 50 km | 1.65° |

A body whose celestial body or position is unknown gets no `LocalGravity`; no default is
supplied. The field is attraction to one body, without other bodies' pull.

## 3. Static visual path

`lunco:layer:lodViz = false` draws a static mesh instead of streamed tiles. `targetRes`
then reduces only that mesh. Queries and the collider keep the native crop.
