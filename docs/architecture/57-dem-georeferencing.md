# 57 — DEM Georeferencing — the raster is the source of truth

> Status: Active · Audience: contributors on DEMs, terrain baking, and geo assets

[`crates/lunco-geotiff`](../../crates/lunco-geotiff/src/lib.rs)
is the one place georeferencing is encoded and decoded, shared by the writer
(`lunco-assets-processing`) and the reader (`lunco-terrain-bake`). Companion to
[`55-scene-addressing-and-roots.md`](55-scene-addressing-and-roots.md) and
[`56-asset-resolution-and-cache.md`](56-asset-resolution-and-cache.md) — same
principle (*one source of truth, derive the rest*), applied to spatial reference
rather than asset identity.

## Principle

**The raster carries its own georeferencing, and everything else derives from
it.** The raster is the only copy that cannot disagree with the pixels it
describes. Position is never re-stated in a sidecar: `metadata.yaml` keeps only
provenance (source product, URL, sha256) — facts the raster cannot carry.

Without tags, an external GIS opens the heightmap as a bare grid in *pixel*
units: run Slope on it and every angle is wrong by the ground-sample factor,
with no warning. With them, QGIS and GDAL open the raster correctly scaled in
metres, and a DEM that leaves the pipeline can come back without its position
being re-supplied out of band.

## The frame we write

The crop is centred on a declared point on the body's sphere. The default
equirectangular projection is locally metric at its centre. An explicitly
selected orthographic projection instead represents the body's tangent plane
across the crop, so regional data remains aligned with the simulator's ENU
coordinates. Both GeoTIFFs carry their projection and centre.

Spacing is **node-based**: samples are nodes, so an extent spans `res − 1`
intervals. A crop of `win` source nodes at spacing `scale` spans
`(win - 1) * scale` metres, regardless of output resolution. The DEM processor
passes that sampled span to `GeoTransform::centred_square`; for example,
513 nodes at 4 m spacing cover 2048 m. Processor bake keys include the pipeline
version, so a georeferencing change invalidates previously processed output.

Missing elevation samples are owned by the native DEM processor. Native spherical reprojection preserves unresolved coverage as NaN rather
than copying nearby postings. The processor admits gaps within 64 neighbour rings, then
minimizes squared discrete curvature only at missing nodes, holding measured
heights fixed. The biharmonic system carries surrounding slopes into the gap
instead of flattening curved crater walls. A bounded deterministic, diagonally
preconditioned conjugate-gradient solve must converge before output is written.
Artifacts are stored as float64. Filled heights are
interpolated estimates, not measured crater relief;
the coverage artifact identifies unsupported source samples. The same solver precedes
normal-map derivation so geometry and shading share the repaired surface.

`GeoTransform` is the in-memory form — `pixel_size_m` (one spacing, both axes),
`origin_x_m`/`origin_y_m` (model position of the upper-left sample; +X east,
+Y north, Y decreasing per row), `body_radius_m`, and the crop-centre
`center_lat_deg`/`center_lon_deg`. `GeoTransform::centred_square` builds it for
a centred square crop.

## Writer contract (`write_geo_tags`)

Called by the bake (`crates/lunco-assets-processing/src/process.rs`) on every emitted
heightmap. Writes:

- `ModelPixelScale` — one spacing for both axes (square pixels only).
- `ModelTiepoint` — raster (0,0) ↦ the model's upper-left sample.
- A `GeoKeyDirectory` (encoded by `geotiff-core`, which owns key ordering,
  value-offset indices, and ASCII terminators):
  - `GTModelType` = projected; `GTRasterType` = **`RasterPixelIsPoint`**,
    matching the node-based spacing.
  - `GTCitation` — the body frame token (`MOON_ME` / `MOON_PA` / `WGS84`),
    written only when the manifest declares one (see below).
  - User-defined geographic CS on the body's sphere:
    `GeogSemiMajorAxis` = `GeogSemiMinorAxis` = body radius, angular units
    degrees, `GeogCitation` naming the body for a human (`"Moon 2000"`, or the
    Earth mean sphere for `WGS84`).
  - User-defined projected CS: equirectangular or orthographic, linear units
    metres, `ProjCenterLat` and `ProjCenterLong` at the crop centre. The
    equirectangular form also sets `ProjStdParallel1` to the centre latitude.

## Reader contract (`read_geo_tags`)

Reads back our own files, and third-party GeoTIFFs that fit the pipeline's
model:

- `ModelPixelScale` is required, and X/Y spacing must agree — the whole
  pipeline speaks ONE spacing for both axes, so an anisotropic raster is
  rejected here, not sampled skewed.
- `ModelTiepoint` is required and may anchor **any** raster coordinate — a
  third-party raster's tiepoint need not sit at (0,0); the reader shifts it
  back to the model position of raster (0,0).
- GeoKeys are resolved through the key directory, never positionally — a
  third-party file orders its doubles however it likes.
- `GTRasterType`: `PixelIsPoint` is taken as-is; `PixelIsArea` — the spec (and
  GDAL) default when the key is absent — anchors the *outer corner* of the
  corner pixel, so the origin is shifted half a pixel inward to the node
  convention the pipeline speaks; any other value is rejected.
- The body radius is read when present; its absence is not an error (a
  third-party raster may carry an EPSG code instead of user-defined axes).
- `GTCitation` is parsed as the body frame when it holds a known token;
  anything else — including absence — leaves `GeoTransform::frame` as `None`.
- Failures are `GeoReadError` variants that name what is missing
  (`NoPixelScale`, `NoTiepoint`, `Malformed(…)`) — the caller's job is to tell
  a human how to fix the file, not to fail quietly.

## Consumers: no fallback

`crates/lunco-terrain-bake/src/dem.rs` (`read_geotiff_transform`,
`height_grid_from_geotiff`) takes the raster's extent from its own tags —
**no fallback**. A raster without georeferencing fails with
`DemError::NoGeoreferencing`, because a guessed extent would put terrain
silently at the wrong scale. This is the load-error-not-silent-precedence rule
in practice.

## `lunco:anchor:*` does not disappear

The USD anchor is load-bearing beyond the DEM: `lunco-usd-sim-celestial`
uses it to place a **site** for sun/Earth geometry, and a scene may author an
anchor with no terrain at all. The rule is therefore narrower than "delete it":

> Where a scene references a georeferenced DEM, the DEM is authoritative for
> that terrain's extent and scale. A scene with no DEM authors its anchor
> exactly as before.

Author position once, in whichever artifact actually has it.

A terrain takes each `lunco:anchor:*` field that it does not author from the
site it stands under, the anchored scene root. An Earth site therefore needs no
`lunco:anchor:body` on its terrain. A terrain that names another body than its
site is reported as `site-anchor-body` and does not join the globe. A live edit
of these fields on the terrain takes effect without a reload.

### Standing a prim on the map

A prim below the anchored scene root takes a latitude and longitude with
`LunCoAnchorAPI`. `lunco:anchor:heightReference` says what `lunco:anchor:height`
is measured from:

- `surface` (default): the body's reference surface. The prim is mounted on the
  body's surface grid.
- `terrain`: the ground of the scene's elevation map. The prim stays below its
  scene parent, stands upright along the local vertical, and keeps its authored
  heading. Its authored translation is not used.

`lunco-celestial-spatial` places `terrain` prims with the search behind
`GroundAtGeolocation`, in the update that publishes the height field and before
physics judges initial poses. A dynamic or kinematic body is placed once; later
terrain changes do not move it. Until a map covers the place the prim is hidden
and `RuntimeDiagnostics` carries a `ground-anchor-no-terrain` warning. A place
outside the finished map is the error `ground-anchor-outside-map`: the prim stays
hidden and its bodies are paused. An unknown token, or `terrain` on the scene root
or a terrain prim, is the error `geodetic-anchor-invalid`.
`assets/scenes/tests/terrain_imagery/anchor_on_ground.usda` is the gate.

## The body reference frame is declared, not transformed

The tags say *where on a sphere* the crop sits; the **frame** those
coordinates are in is a separate fact, and it matters: LRO/LOLA/NAC products
are MOON_ME (mean-Earth); the principal-axis frame MOON_PA differs by ≈ 875 m
on the surface — larger than a whole crop's placement tolerance.

Only the source product's provenance can know its frame, so it enters the
pipeline where provenance does — the manifest. `frame = "MOON_ME"` in a
`[*.process]` block (correct for anything LROC/LOLA-derived; `"MOON_PA"` for
ephemeris-frame data; `"WGS84"` for Earth products such as Copernicus DEM and
Sentinel-2; any other value rejected at process time) is stamped into the
raster as the `GTCitation` token and read back as `lunco_geotiff::GeoFrame` on
`GeoTransform::frame`. A frame names its body (`GeoFrame::body_naif`): the
terrain bake rejects a DEM whose declared frame belongs to a different body
than the terrain's `lunco:anchor:body`. A manifest that does not
know declares nothing, and every reader sees `None` — *unknown*, never a
default: a guessed frame is indistinguishable from a correct one until
something is 875 m off.

**Open:** declaration only. If MOON_PA data ever has to coexist with a MOON_ME
crop, the ME↔PA transformation is new work; nothing in the pipeline performs
it today.

## Native source projection

`read_source_raster` reads standard GeoKeys, the source datum, false origin,
pixel scale and tiepoints, and normalizes PixelIsArea versus PixelIsPoint
registration. It handles:

- spherical north/south polar stereographic, equirectangular and orthographic
  sources (planetary products);
- geographic latitude/longitude in degrees on EPSG:4326 or a user-defined
  datum (Copernicus DEM GLO-30 tiles);
- transverse Mercator on the source datum, including WGS84 UTM
  `EPSG:326xx`/`327xx` (Sentinel-2 L2A tiles; Serbia is zones 33N/34N).

Spherical planetary projections on an ellipsoid, other EPSG codes, matrix
transforms and other projections are explicit errors.

## Earth: WGS84 sources on the simulation sphere

The simulator models every body as a sphere; Earth (NAIF 399) has the
`lunco_celestial_data::EARTH_MEAN_RADIUS_M` (6371 km) radius, and its
latitude/longitude are WGS84 geodetic coordinates — the convention site anchors
already use. A WGS84 source is therefore sampled by evaluating its own
projection on the WGS84 ellipsoid at the body latitude/longitude, and the
output crop is written on the body sphere. An ellipsoidal source must be WGS84
and its recipe must declare `frame = "WGS84"`; that frame supplies the output
sphere. A spherical source keeps its own sphere.

The crop is therefore exact in latitude/longitude, and its local metres are
the body sphere's: at 45° the sphere's metric differs from WGS84 ground
distance by about 0.3 %, under a 10 m Sentinel-2 pixel across a 2 km field.
Copernicus heights are orthometric (EGM2008); a scene anchors them through
`lunco:anchor:height` or the recipe's `source_height_offset_m`. The output crop uses the inverse of the projection encoded by
`write_geo_tags`: equirectangular by default, or orthographic when the recipe
sets `output_projection = "orthographic"`. Equirectangular crops crossing a pole
and orthographic crops extending beyond the tangent hemisphere are rejected. See
[artifact processing](asset-processing.md) for the recipe and output lifecycle.

## Crop lattices: one sampler for artifacts and runtime layers

`lunco_geotiff::CropLattice` is a regular metric grid in a crop-centred
projection on a body sphere. The offline processor samples sources onto it to
write crops, and runtime presentation layers sample sources onto a loaded
terrain's own crop through it, so both place a source sample at the same body
latitude/longitude. `CropLattice::cells_over` covers a node-registered DEM crop
with cell-centred texels — the layout of a texture draped over that terrain.
Bilinear reconstruction skips no-data neighbours; categorical rasters (a
classification map) use nearest reconstruction.

The terrain retains its crop's georeferencing as `TerrainCropGeoreference`
after the native DEM build. A terrain built without georeferencing (the web
worker path) has none, and georeferenced layers report that instead of guessing
a placement.

## Runtime imagery drapes

Dated satellite imagery is selected and draped while the scene runs, without a
bake. A Twin pins each band raster (Sentinel-2 L2A B04, B08, SCL) as a dataset
and tags it with an `[<id>.imagery]` domain table (scene, datetime, band, cloud
cover, reflectance scale/offset). The Rhai library
`lunco://scripting/lib/imagery.rhai` groups the `ListDatasets` rows into
acquisitions, chooses one by date and cloud cover, and builds the
`SetTerrainImagery` command. `lunco-terrain-surface::imagery` then:

1. admits each source address through `lunco-assets-core`'s
   `load_source_uri` — a Twin file's stable address (`twin_address(...)` in
   Rhai, or a dataset's `artifact_uri`) resolves to its open mount, and an
   address whose Twin is not open fails the request — then reads it, bounded
   per band;
2. requires each source to lie on the terrain's body — a WGS84 source needs a
   DEM that declares `WGS84`, and a spherical source must share the DEM's
   sphere;
3. reads only the source window the terrain crop covers, reprojects the bands
   onto the crop's cell lattice, masks the requested classification values,
   and computes the product (`ndvi` or `reflectance`);
4. publishes an sRGB drape whose alpha is coverage, on the async compute pool.
   A newer request retires an in-flight one by generation, so completion order
   never selects the layer.

The simulation World owns the request, the product and the query. The window
receives each entity's imagery state with the drape's texels
(`MirroredTerrainImagery`), builds its own texture and binds it to the looks it
draws.

The drape replaces the terrain shader's unlit overlay layer on streamed tiles
only; the USD-projected terrain look is never modified, and
`ClearTerrainImagery` restores the authored overlay. The `TerrainImagery` query
reports each terrain's generation, label, state (`loading`, `ready`,
`failed` with its error) and the product statistics over unmasked texels;
given terrain-local `points` (east = `x`, north = `-z`) it also returns the
product value under each, or `()` where masked or outside the crop. The
product is a pure function of the pinned source bytes and the request, so a
replay over the same cached datasets reproduces it without a network.
The production gate is `assets/scenes/tests/terrain_imagery/terrain_imagery_runtime.usda`.

### Imagery on a prim, without a DEM

The same request with a `target` drapes the product on that prim instead of the
terrains: a flat field plane or authored ground, in a scene with one site
anchor. The target is a `Plane` or `Mesh` prim, or a prim with one child that
has geometry. Its geometry is read from the composed stage, so a headless
simulation, which holds no render meshes, places it the same way. It carries a shader material that declares the overlay layer, as
`terrain_layered.wesl` does. Its texture coordinates must be a planar map of
its footprint. The owner fits an affine map from the mesh's UVs to site
positions and refuses the target unless that map reproduces every vertex. It
then places each texel centre on the body through the site's tangent frame,
the conversion `site_geolocation` uses. It samples the whole decoded bands
there through `lunco_geotiff::GeoRaster`. A spherical source must share the
site body's sphere, and a WGS84 source needs a site on Earth. Products, masks
and colours are those of the terrain drape. The drape replaces the prim look's
overlay texture and weight. Clearing it, or loading a newer request, restores
the overlay the look carried before. A look its owner rewrites under a drape is
captured again. In the `TerrainImagery` query a prim entry has `prim: true`,
`overlay` (whether its look shows the drape) and its `entity`. Its `points` are
site-frame `[x, z]`. A target that is not drapeable reports `failed` with the
reason. The gate is `assets/scenes/tests/prim_imagery.usda`.

## Rasters from an outside analysis

A GIS tool can return a raster (a slope map, a class map, a viewshed) for the same ground. A raster is
an asset; there is no import subsystem.

- **Read its values.** `LoadRasterLayer` loads one band of a GeoTIFF from an asset URI as a named scene
  layer, and the `RasterLayer` query samples it at latitude/longitude points. No terrain is needed.
  `lunco_geotiff::GeoRaster` refuses a file without georeferencing.
- **Show it on the ground.** Use a runtime imagery drape for the products listed above, or author a
  prepared image as a map of the terrain's `UsdShade` material. Prepare it with a `map` step on the
  same grid as the DEM; see [artifact processing](asset-processing.md).
- **Do not align by pixel size.** Two rasters of equal dimensions can still cover different ground, and
  a hazard map that is slightly displaced is worse than none.
- **Routes are not rasters.** Convert the points to site coordinates and author waypoints; see
  [waypoints in USD](waypoints-in-usd.md).

Not built: a USD terrain layer that drapes any georeferenced raster and compares its footprint with the
DEM's.
