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

## Verification

`assets/scenarios/tests/file_formats.rhai` on
`assets/scenes/tests/file_formats/` reads good and malformed GeoJSON, CSV and
JSONL files and checks the conversions against reference values.
