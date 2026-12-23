# 63 — Data Formats for Scripts

> Status: Active · Audience: contributors adding a file format, and Twin authors reading outside data from Rhai

A Twin reads outside data: field boundaries, sensor logs, weather, satellite
rasters. Each format is split between two layers.

- **Rust reads and writes the bytes.** Binary, large or performance-critical
  formats, anything that must be safe against bad input, and all coordinate
  math. It returns plain Rhai values (strings, numbers, maps, arrays) and
  reports malformed input as an error that names the line, row, point or
  field. No row is skipped silently.
- **Rhai libraries give a format its meaning.** Text and domain formats are
  interpreted in `assets/scripting/lib/*.rhai`, so a Twin can read, extend or
  replace them without rebuilding the engine.

Before writing a parser or algorithm, use an existing crate (see the strict
rule in `AGENTS.md`): CSV uses `csv`, JSON and JSON Lines `serde_json`,
TOML `toml`, GeoTIFF `tiff` with `geotiff-core`, and `GDAL_METADATA`
`quick-xml`.

| Format | Rust (engine) | Rhai library |
|---|---|---|
| A text file in the Twin | `twin_read(path[, max_bytes])` → handle, `twin_read_result(id)`; worker read, 4 MiB default, 16 MiB at most, inside the Twin only, never `.lunco/` | |
| JSON, TOML | `parse_json`, `parse_toml` | |
| CSV | `parse_csv(text[, #{ delimiter, header }])`, `to_csv(rows, columns)` | |
| JSON Lines | `parse_jsonl(text)`, `to_jsonl(values)` | |
| Measured time series | dataset `kind = "timeseries"` ([recipe](asset-processing.md#time-series)); the artifact is JSON, and a [`LunCoDatasetAPI` prim](22-domain-cosim.md#reference-data-as-a-participant) publishes its values as ports; `period_totals(samples, options)` makes [daily totals](asset-processing.md#daily-and-other-period-totals) | |
| GeoJSON (RFC 7946) | `parse_json`; `site_positions` and the geodesy below | `geojson.rhai`: features, validation, site points, area and length |
| STAC, other HTTP JSON | `http_request`, `http_result` | `stac.rhai` |
| GeoTIFF, COG | dataset `window` reads, composites, `LoadRasterLayer` sampling, imagery drapes | `imagery.rhai` |

## Celestial data and geodesy

Coordinate math stays in Rust (`lunco-celestial`); scripts call it. Points are
`#{ lat, lon, height }` or `[lat, lon, height?]` in degrees and metres.

- `celestial_bodies()`, `celestial_body(id | name)`: the body registry.
- `site_frame()`: the scene's `SiteAnchor`, its body and radius.
- `site_position(point)`, `site_geolocation([x, y, z])` and the batch forms
  `site_positions(points)`, `site_geolocations(positions)`: site frame ↔
  latitude/longitude, exact inverses through the tangent frame
  `geolocation` uses. A batch reads the site frame once and converts every
  point in Rust, so a polygon or a grid costs one world access; an invalid
  point throws an error naming its index.
- `geodetic_to_body_fixed`, `body_fixed_to_geodetic`, `great_circle_distance`
  and `wrap_lon`: geodesy on a sphere of a given radius.

The spatial bridge (`lunco-scripting-bridge-spatial`) owns the single world
read (`site_frame`, `celestial_bodies`); the Rhai binding is
`lunco-scripting-rhai-world/src/celestial.rs`.

## Reading a file

File reads and HTTP share one handle mechanism
(`lunco-scripting-rhai-world/src/worker_jobs.rs`): the script gets a handle at
once, the read runs on a worker, and a later presentation or operator callback
consumes the result. A fixed simulation callback cannot start or collect one,
so I/O timing never decides simulation state. Paths are Twin-relative plain
names; one that leaves the Twin (including through a symlink), names
`.lunco/`, is missing, is over its limit or is not UTF-8 gives `ok: false`
with an error that names the file.

## Runtime field heatmaps

A standalone scenario can display a small field without authoring grid meshes.
Use `geojson::to_site` for a validated GeoJSON Polygon. For another body,
supply a site-frame Polygon with the same closed rings of `[x, y, z]` points.

```rhai
import "lunco://scripting/lib/geojson.rhai" as geojson;
import "lunco://scripting/lib/field_heatmap.rhai" as heat;

// Once per field. Use the site plane at y = 0.25 m and a 50 m spacing.
let field = geojson::to_site(geojson::features(text)[0].geometry);
let grid = heat::grid(field, 50.0, 0.25);

// On a new complete set of readings. Keep the receipt and legend together.
let view = heat::frame(grid, samples, "Moisture (%)", 20, 40);
let receipt = cmd("ReplaceRuntimeObjects", #{
    doc_id: doc, group: "moisture", objects: view.objects
});
```

`grid.centers` maps each cell key to its site position. The lattice starts at
the site origin. Cell `x2_z-7` has its centre at (125, −325) m in the XZ plane at 50 m spacing.
A centre must fall inside the outer ring and outside the holes. Rows use
half-open spans, including the lower coordinate and excluding the upper.
Tiles stay square at edges. Choose the elevation explicitly for flat ground.
The library bounds each grid to 256 rows and 256 cells to keep both geometry
and measurement markers within the scripting budget.

Use the same keys in `samples`. Give each cell a finite value and a source,
for example `samples[key] = #{value: 31.5, source: "measured"}`. Missing or
invalid readings reject the frame before any replacement. Both sources use
blue below the first threshold, teal from the first up to the second, and
gold from the second onward. A raised white square marks a measurement.
Modeled cells use `source: "modeled"` and have no square.

Use the mounted scene's document ID and a dedicated group. Check the command
result, resolving a pending receipt with `command_result(receipt.id)`.
Publish `hint("moisture", view.legend)` only after a successful replacement.
The named card follows guided HUD visibility. To retire the field, replace
the same group with `objects: []` and call `clear_hint("moisture")` on success.
The tiles use no colliders and leave the scene document unchanged.

## Verification

`assets/scenarios/tests/file_formats.rhai` on
`assets/scenes/tests/file_formats/` reads good and malformed GeoJSON, CSV and
JSONL files and checks the conversions against reference values.

For the heatmap, open the same Twin in a window with `OpenTwinAsset` using
`lunco://scenes/tests/file_formats/twin.toml`. Once ready, run
`RunScenarioAsset` with `source_asset` set to
`lunco://scenarios/tests/field_heatmap.rhai`, `owner_twin_id` from
`InspectWorkbench.twin_id`, `target` from `find_path("/FileFormats")` and
`reload_policy` set to `"restart"`. Look for `FIELD HEATMAP: PASS`. The test
reads the field boundary, checks live geometry, materials and legend, then
replaces and clears the group.
