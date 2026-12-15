// Contract of `lunco://scripting/lib/stac.rhai`, from a reply shaped like a
// STAC API search (Earth Search v1 Sentinel-2 L2A items). No network: the
// reply below is a fixture. Covers the search body, items ordered by date
// with cloud cover and band reflectance, windowed `declare_dataset` entries
// that `imagery.rhai` groups into one acquisition, and the errors for a
// missing asset and a reply that is not a FeatureCollection.
import "lunco://scripting/lib/stac.rhai" as stac;
import "lunco://scripting/lib/imagery.rhai" as imagery;

const REPLY = `{
  "type": "FeatureCollection",
  "features": [
    {
      "type": "Feature", "id": "S2B_34TDR_20250517_0_L2A",
      "properties": { "datetime": "2025-05-17T09:40:41Z", "eo:cloud_cover": 63.5 },
      "assets": {
        "red": { "href": "https://data.example.org/S2B_34TDR_20250517/B04.tif",
                 "raster:bands": [{ "scale": 0.0001, "offset": -0.1, "nodata": 0 }] },
        "nir": { "href": "https://data.example.org/S2B_34TDR_20250517/B08.tif",
                 "raster:bands": [{ "scale": 0.0001, "offset": -0.1, "nodata": 0 }] },
        "scl": { "href": "https://data.example.org/S2B_34TDR_20250517/SCL.tif" }
      }
    },
    {
      "type": "Feature", "id": "S2A_34TDR_20250512_0_L2A",
      "properties": { "datetime": "2025-05-12T09:40:39Z", "eo:cloud_cover": 8.0 },
      "assets": {
        "scl": { "href": "https://data.example.org/S2A_34TDR_20250512/SCL.tif" },
        "red": { "href": "https://data.example.org/S2A_34TDR_20250512/B04.tif",
                 "raster:bands": [{ "scale": 0.0001, "offset": -0.1, "nodata": 0 }] },
        "nir": { "href": "https://data.example.org/S2A_34TDR_20250512/B08.tif",
                 "raster:bands": [{ "scale": 0.0001, "offset": -0.1, "nodata": 0 }] }
      }
    }
  ]
}`;

const BANDS = #{ B04: "red", B08: "nir", SCL: "scl" };

fn simulation_dependencies(me, ctx) {
    #{ modelica_entities: [], entity_reads: [], entity_writes: [], query_reads: [], required_inputs: [] }
}

fn area() { #{ min_lat: 45.33, min_lon: 19.85, max_lat: 45.36, max_lon: 19.90 } }

fn thrown(f) {
    try { f.call(); return ""; } catch (error) { return "" + error; }
}

fn on_start(me, ctx) {
    let checks = [];
    let body = stac::search_body("sentinel-2-l2a", area(), "2025-05-01", "2025-05-31", 20.0, 10);
    checks += [
        t_true(body.collections == ["sentinel-2-l2a"], "the search names its collection"),
        t_true(body.bbox == [19.85, 45.33, 19.90, 45.36], "the bbox is west, south, east, north: " + body.bbox),
        t_true(body.datetime == "2025-05-01T00:00:00Z/2025-05-31T23:59:59Z", "the dates cover both days: " + body.datetime),
        t_true(body.query["eo:cloud_cover"].lte == 20.0 && body.limit == 10, "cloud cover and limit are in the body"),
    ];

    let found = stac::items(REPLY);
    checks += [
        t_true(found.len() == 2, "both items are read"),
        t_true(found[0].id == "S2A_34TDR_20250512_0_L2A" && found[1].datetime == "2025-05-17T09:40:41Z",
            "items are ordered oldest first"),
        t_true(found[0].cloud_cover == 8.0, "cloud cover is read: " + found[0].cloud_cover),
        t_true(found[0].assets.red.scale == 0.0001 && found[0].assets.red.offset == -0.1,
            "band reflectance scale and offset are read"),
        t_true(found[0].assets.scl.scale == (), "an asset without raster bands has no scale"),
    ];

    let entries = stac::band_entries(found[0], BANDS, area());
    let red = entries["S2A_34TDR_20250512_0_L2A_B04"];
    checks += [
        t_true(entries.len() == 3, "one entry per band: " + entries.keys()),
        t_true(red != () && red.url == "https://data.example.org/S2A_34TDR_20250512/B04.tif", "the B04 entry reads the red asset"),
        t_true(red.dest == "imagery/S2A_34TDR_20250512_0_L2A/B04.tif", "the band lands in the item's folder: " + red.dest),
        t_true(red.window.min_lat == 45.33 && red.window.max_lon == 19.90, "the entry reads only the area"),
        t_true(entries["S2A_34TDR_20250512_0_L2A_SCL"].imagery.reflectance_scale == 0.0001,
            "the classes band carries the item's reflectance scale too"),
    ];

    // The entries' imagery tables are what imagery.rhai groups, as the
    // ListDatasets rows of declared datasets would carry them.
    let rows = [];
    for key in entries.keys() {
        rows.push(#{ artifact_uri: "twin:/" + entries[key].dest, metadata: #{ imagery: entries[key].imagery } });
    }
    let acquisitions = imagery::acquisitions(rows);
    checks.push(t_true(acquisitions.len() == 1 && acquisitions[0].bands.len() == 3
            && acquisitions[0].cloud_cover == 8.0,
        "imagery.rhai groups the bands into one acquisition: " + acquisitions));

    let missing = thrown(|| stac::band_entries(found[0], #{ B11: "swir16" }, area()));
    checks.push(t_true(missing.contains("has no asset swir16 for band B11"), "a missing asset is named: " + missing));
    let not_a_search = thrown(|| stac::items(`{"type": "Feature"}`));
    checks.push(t_true(not_a_search.contains("FeatureCollection"), "a reply that is not a search is refused: " + not_a_search));

    report_verdict(checks, "STAC ITEMS", "STAC_ITEMS");
}
