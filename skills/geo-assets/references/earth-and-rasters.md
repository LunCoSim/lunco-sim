# Earth data and rasters in a running scene

WGS84 geographic (EPSG:4326) and UTM (EPSG:326xx, 327xx) GeoTIFFs are read on the ellipsoid and cropped onto
the 6371 km Earth sphere. Set `frame = "WGS84"` in the recipe, and `lunco:anchor:body = 399` with the crop
centre on the terrain. A DEM of another body is rejected. Details:
[Earth sources](../../../docs/architecture/57-dem-georeferencing.md#earth-wgs84-sources-on-the-simulation-sphere).

Site data belongs in the Twin's `Assets.toml`. Pin the hash, and put the licence attribution in `name` and in
the Twin's notes.

## Height

Copernicus GLO-30 tiles are 1° × 1°, named by the south-west corner, with EGM2008 heights:

```toml
[field_dem]
name = "Copernicus DEM GLO-30 N45 E020 — © DLR e.V. 2010-2014 and © Airbus Defence and Space GmbH 2014-2018, provided under COPERNICUS by the European Union and ESA"
url = "https://copernicus-dem-30m.s3.amazonaws.com/Copernicus_DSM_COG_10_N45_00_E020_00_DEM/Copernicus_DSM_COG_10_N45_00_E020_00_DEM.tif"
sha256 = "<pinned SHA-256>"

[field_dem.process]
kind = "dem"
output_root = "twin"
output = "terrain/field"
frame = "WGS84"
center_lat = 45.25
center_lon = 20.40
window_m = 2048.0
target_resolution = [257, 257]
```

## Read a part of a cloud-optimised GeoTIFF

```toml
[s2_20250512_b04]
name = "Sentinel-2 B04, 2025-05-12, field"
url = "https://…/B04.tif"
dest = "imagery/S2_20250512_B04.tif"
window = { min_lat = 45.33, min_lon = 19.85, max_lat = 45.36, max_lon = 19.90 }
```

The server must answer byte ranges. Limits: 256 MiB fetched and 8192² samples. A box off the raster is an
error, and a window excludes an archive or `extract`. `sha256` is the hash of the installed window. A script
can declare the same entry with `declare_dataset`.

## Join tiles and dates: `composite`

```toml
[red_composite]
name = "Red, May tiles then August"
url = ""
dest = "composites/red.tif"
composite = { min_lat = 45.243, min_lon = 20.390, max_lat = 45.257, max_lon = 20.413, width = 180, height = 160, filter = "nearest", sources = [
  { band = "imagery/S2_20250512_B04.tif", classes = "imagery/S2_20250512_SCL.tif", mask_classes = [3, 8, 9, 10], label = "2025-05-12", attribution = "Copernicus Sentinel-2 data 2025" },
  { band = "imagery/S2_20250803_B04.tif", label = "2025-08-03", attribution = "Copernicus Sentinel-2 data 2025" },
] }
```

Each cell takes the first source with a valid, unmasked value. Sources are already on disk (cache path or
`twin:/…`) and in WGS84. Use `nearest` for classes. The file's metadata reports the cells of each source and
the missing cells. Gate: `assets/scenarios/tests/raster_composite.rhai`.

## Sentinel-2 images on the ground

Do not bake dated images into the terrain. Keep each band as a plain dataset and describe it:

```toml
[s2_20250512_b04.imagery]
scene = "S2B_MSIL2A_20250512T094039_N0511_R036_T34TDR"
datetime = "2025-05-12T09:40:39Z"
band = "B04"          # B04, B08 or SCL
cloud_cover = 12.4
reflectance_scale = 0.0001
reflectance_offset = -0.1
```

From processing baseline 04.00 the product offset is −1000 before the division by 10000. SCL holds classes:
never interpolate it. Attribution: "Contains modified Copernicus Sentinel data (year)".

In Rhai import `lunco://scripting/lib/imagery.rhai`. Group `ListDatasets` with `imagery::acquisitions`, pick with
`imagery::acquisition_on_or_before`, and send
`cmd("SetTerrainImagery", imagery::ndvi_request(acquisition, opacity, resolution))`. `query("TerrainImagery", #{})`
gives progress and values at `points`; `ClearTerrainImagery` removes the image. Without a DEM add
`target: find_path("/Site/Field")`; its material must declare the overlay and its UVs must cover the footprint.
Bands come from `twin_address("twin:/…")` or a `lunco://` address. See
[imagery drapes](../../../docs/architecture/57-dem-georeferencing.md#runtime-imagery-drapes).

## Values and places

- Raster value: `cmd("LoadRasterLayer", #{ layer, source, unit })`, then
  `query("RasterLayer", #{ layer, points: [[lat, lon], …], filter })`. A point off the raster or without data gives
  `()`. `state` is `loading`, `ready` or `failed`. `UnloadRasterLayer` frees it. Gate: `raster_layers.rhai`.
- Scene position to coordinates: `site_geolocation([x, y, z])`.
- Ground at a coordinate: `query("GroundAtGeolocation", #{ lat, lon })` gives position, height, normal and slope, or
  `found: false`. Gate: `ground_at_geolocation.rhai`.
- Put a prim there: `LunCoAnchorAPI` with body, `lat`, `lon` and
  `token lunco:anchor:heightReference = "terrain"`; the height is then above ground. For a rigid body give its origin's
  height above its lowest point, plus clearance on a slope. Gate: `anchor_on_ground.rhai`.
- A value for a model port: a `LunCoDatasetAPI` prim; see
  [reference data](../../../docs/architecture/22-domain-cosim.md#reference-data-as-a-participant).
