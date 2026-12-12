# Earth imagery field fixture

Repository-owned inputs for the runtime imagery gate
`assets/scenes/tests/terrain_imagery/terrain_imagery_runtime.usda`. The values are synthetic and
deterministic; regenerate them with:

```text
cargo run -p lunco-geotiff --example generate_earth_imagery_fixture -- \
    assets/scenes/tests/terrain_imagery/fixtures/earth_imagery_field
```

- `materials/textures/heightmap.tif` is a 129 × 129 float32 DEM crop, 1280 m
  square, centred on 45.25 N 20.40 E in the processed-DEM layout: crop-centred
  equirectangular on the Earth simulation sphere, frame `WGS84`.
- `imagery/S2_<date>_<band>.tif` are Sentinel-2 L2A-shaped bands (B04, B08,
  SCL) in UTM zone 34N (EPSG:32634): 180 × 180 area pixels of 10 m, uint16
  digital numbers with the L2A offset (reflectance = DN / 10000 − 0.1).
  Four parcels change between the 2025-05-12 pass (cloud over the south-east
  parcel, SCL class 9) and the 2025-08-03 pass (wheat harvested, maize at full
  canopy).
- `imagery/S2_OFFSITE_B04.tif` lies 30 km east of the site and is the
  no-overlap negative case.
