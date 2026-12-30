---
name: geo-assets
description: >
  Add, download, crop and bake geographic data for a LunCoSim Twin: lunar or Earth DEMs,
  orthophoto albedo, normal, slope and shade maps, Sentinel-2 and Copernicus tiles, time
  series, Assets.toml entries, processing recipes, merging height maps, craters below DEM
  resolution, terrain layers in USD, stale bakes and failed downloads. Use for "add this
  landing site", "bake the terrain", "import a GeoTIFF", "drape a satellite image". For
  terrain that looks wrong although its maps are ready use render-quality; for USD library
  assets use use-asset-library.
---

# Geo assets: from a public product to terrain in a Twin

A Twin declares each source in its `Assets.toml`. The native pipeline (`crates/lunco-assets`,
processors in `crates/lunco-assets-processing`, pure Rust, no GDAL) downloads, checks, crops
and bakes it. The Twin's repository then holds the recipe, not the terrain files.

Read [asset processing](../../docs/architecture/asset-processing.md) for the manifest
contract. Read when needed:

| Topic | File |
|---|---|
| Earth: Copernicus, Sentinel-2, windows, composites, drapes, points on a map | [references/earth-and-rasters.md](references/earth-and-rasters.md) |
| Terrain material, layers, small craters, contact lattice | [references/terrain-in-usd.md](references/terrain-in-usd.md) |
| Consent dialog, required data, failed downloads, acceptance drivers | [references/provisioning.md](references/provisioning.md) |
| Frames, datums, projections | [DEM georeferencing](../../docs/architecture/57-dem-georeferencing.md) |
| Caches and paths | [asset resolution](../../docs/architecture/56-asset-resolution-and-cache.md) |

## 1. Commands

Run from the repository root. `<TWIN>` is a folder with `twin.toml` and `Assets.toml`;
`<key>` is the `[section]` name.

```sh
cargo run -p lunco-assets -- list     --twin <TWIN>
cargo run -p lunco-assets -- download --twin <TWIN> -a <key>   # without -a: every entry, can be many GB
cargo run -p lunco-assets -- process  --twin <TWIN> -a <key> --quality coarse
cargo run -p lunco-assets -- process  --twin <TWIN> -a <key>   # full resolution
cargo run -p lunco-assets -- verify   --twin <TWIN> -a <key>
```

- `coarse` quarters `target_resolution` (at least 64) for a quick look. `--force` reruns a
  valid recipe.
- In the application: Settings ▸ Data & libraries, or `RequestDataset`,
  `ProcessDataset { id, force }`, `CancelDataset`, `ListDatasets`. In Rhai: `assets::bake(id)`,
  `assets::bake_scope(scope)`. A repeated bake skips current outputs.

## 2. Add a site on the Moon

1. Find the product. LROC stereo DEMs: `https://data.lroc.im-ldi.com/lroc/view_rdr/NAC_DTM_<SITE>`,
   files under
   `https://pds.lroc.im-ldi.com/data/LRO-L-LROC-5-RDR-V1.0/LROLRC_2001/DATA/SDP/NAC_DTM/<SITE>/`.
2. Read its label or tags. PDS3 `.IMG` in simple cylindrical, equirectangular or polar
   stereographic, and spherical polar stereographic, equirectangular or orthographic GeoTIFFs,
   give their own registration. A plain TIFF needs `pixel_scale_m` and all four
   `src_min/max_lat/lon`. **LROC label longitudes are 0–360° E; write `center_lon` the same
   way.** Do not take the crop from `CENTER_LONGITUDE` of an extent-based product.
3. Choose the centre, `window_m`, and a square `target_resolution` of about `window_m` divided
   by the source's metres per pixel.
4. Write the entry. With an empty `sha256` the first download prints the hash; paste it in.

   ```toml
   [site_dem]
   name = "NAC DTM <SITE>"
   url = "https://…/NAC_DTM_<SITE>.TIF"
   sha256 = ""

   [site_dem.process]
   kind = "dem"
   output = "terrain/<site>"          # a folder
   frame = "MOON_ME"                  # or MOON_PA, WGS84
   center_lat = -85.0
   center_lon = 30.0
   window_m = 1024.0
   target_resolution = [513, 513]
   ```

5. Add the ignore rules (section 4), bake `coarse`, then full, then `verify`.
6. Wire the scene ([references/terrain-in-usd.md](references/terrain-in-usd.md)).

Heights not in metres need `source_height_scale_m_per_unit` and `source_height_offset_m`.
Datums are never guessed. The default crop is equirectangular and distorts positions far from
its centre; use `output_projection = "orthographic"` for a wide ENU-aligned region.

## 3. Processing kinds

| `kind` | Input | Output |
|---|---|---|
| `dem` | height raster | folder with `materials/textures/heightmap.tif`, square float64, georeferenced. Scenes use the folder: `demSource = @terrain/<site>@` |
| `dem_merge` | prepared height maps on one grid | the best map with its voids filled from the others (pipeline step) |
| `dem_craters` | a prepared coarse map | the map with invented craters of sizes it cannot show |
| `coverage` | height raster | PNG mask, 255 where the source has data |
| `albedo` | grayscale orthophoto | linear albedo PNG without the photo's broad sunlight |
| `map` | slope, shade, colour or ortho raster | stretched 8-bit PNG for display and analysis |
| `normalmap` | height raster | local ENU normal PNG |
| `texture` | an image | resized PNG |
| `timeseries` | CSV or JSON table | JSON series with units, gaps and source, or daily totals ([contract](../../docs/architecture/asset-processing.md#time-series)) |
| `gltf` | `.glb` | normalised `.glb`; a source with `EXT_texture_webp` is rejected |
| `pipeline` | several sources | ordered steps with declared artifacts; with `steps = []`, prepared files from several addresses in one folder |

**Fine map inside a coarse map, one window.** Pin both sources with `sha256`. Prepare each with a
`dem` step on the same grid, the better one with `voids = "keep"`, and join them with `dem_merge`
(`fill_from`, `feather_m`). Stretch a coarse map with `filter = "cubic"`; `bilinear` shows its
cells as facets. The step prints how far the maps lie apart where both measure: write a constant
difference into `source_height_offset_m`, with a comment that says how it was measured. Put
`dem_craters` between the coarse `dem` and the merge when the filled ground looks too smooth, and
say in the Twin's documentation that those craters are made up. Craters that a wheel feels are
finer than this grid; use the scene's `fine_craters` layer. Options:
[Merging height maps](../../docs/architecture/asset-processing.md#merging-height-maps).

**Detailed site inside a wide region.** Keep two datasets and author
`lunco:layer:regionalDemSource`, `regionalBlendM` and `regionalHeightOffsetM` beside `demSource`.
Both need the same frame, projection and centre. Preparing the wide map alone changes nothing.

- **Voids:** a single `dem` interpolates up to 5 % and fails above that. Filled ground is an
  estimate.
- **Albedo:** optional `albedo_base_linear` (0.13), `albedo_detail_strength` (0.35),
  `albedo_illumination_radius_m` (40). `albedo_input = "normalized_reflectance"` keeps an already
  normalised map. A photo that covers only part of the window needs a higher `max_void_fraction`
  (0.02). The result is not photometrically calibrated.
- `dem` replaces its whole folder on commit. Keep other maps beside it, not in it.
- A new transform needs a registered native `ProcessorSpec`, with its values in
  `[key.process.parameters]`. Another site or size needs only the manifest.

## 4. Where files go

- `<TWIN>/.cache` by default. `shared = true` uses the shared user cache, one copy per URL for all
  Twins. `LUNCOSIM_CACHE` overrides that cache for CI.
- Raw files land in `sources/<url hash>/` unless `dest` names a path.
- `output_root = "cache"` is the default; `"twin"` writes the artifact into the Twin folder so that
  it travels with it.
- The manifest selects exactly one place. A copy elsewhere is not used.
- Computed terrain stays within the user setting `cache.computed_terrain_max_mib`.

Commit `Assets.toml`, tools, provenance and USD, never downloads or bakes. Check with
`git check-ignore -v <raw> <processed>`. The rules:

```gitignore
twins/**/.cache/
twins/**/terrain/*/materials/
twins/**/terrain/*/.bakekey
```

## 5. Stale, missing, failing

- A leaf bake is complete with its `.bakekey`, a pipeline with `.pipeline.toml`. A folder without
  it is partial.
- The key covers source bytes, effective settings and processor version. If you change what a
  processor writes, raise `PROCESS_PIPELINE_VERSION`
  (`crates/lunco-assets-datasets/src/manifest.rs`). A change of visual tile math needs
  `CACHE_FORMAT_VERSION` (`crates/lunco-terrain-surface/src/tile_cache.rs`).
- After a rebuild of terrain that is already loaded, reload the scene.
- `Memory limit exceeded` for a large texture: raise `max_decode_bytes` in the recipe or the Twin's
  `"assets.texture_decode_max_bytes"` to a bounded value, then rebuild. The recipe wins over the
  Twin, the Twin over the application (1 GiB). Keep `color_space = "linear"` for heights, and check
  that the result is still 16-bit.
- A source that changes behind a fixed URL: set `refresh_hours` and leave `sha256` empty.

## 6. Traps

- `*_50CM` and `*_2M` `.IMG` files beside a DTM are photographs, never heights.
- Heights are metres above the body datum. Place prims at the DEM's own height or anchor them to
  the terrain. Check the datum against the scene's body radius.
- The runtime reads square rasters. Keep the scene's `windowM` and `targetRes` in step with the
  manifest.
- Hillshade and slope are not albedo. Do not use them to hide aliasing.
- An unknown projection must fail. Do not declare it equirectangular.
- For a changed crop, compare kept heights in the file and through `TerrainHeights`. The
  `regional_probe` example in `lunco-terrain-bake` checks two prepared maps; it proves the data, not
  the rendering.

## 7. Verify

1. `verify` passes, and `ListDatasets` shows the entry installed.
2. The scene loads without a data hold, and `TerrainLodStatus` settles.
3. Heights at known points agree with the source, and downward rays hit where `TerrainHeight` says.
4. Look at the ground from close up and from above. For the join with the globe use
   [render-quality](../render-quality/SKILL.md).

### Verify automatic lunar DEM registration

Run both fixtures in your own windowed production session:
`scenes/tests/lunar_dem_continuation.usda` (coordinates omitted) and
`scenes/tests/lunar_dem_georeferenced.usda` (coordinates from the DEM). The scenario waits for the
material and for settled streaming. A headless run cannot give this verdict, because the boundary
geometry exists only with a renderer. Zero defaults and site projection are in the
[geometry contract](../../docs/architecture/60-curvature-elevation-and-gravity.md).
