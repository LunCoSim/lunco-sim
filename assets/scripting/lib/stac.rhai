// STAC catalogue search for dated imagery, feeding `declare_dataset`.
//
// A Twin script searches a STAC API (for example Element 84 Earth Search,
// `https://earth-search.aws.element84.com/v1`) with `http_request`, reads the
// items with `items`, chooses one, and declares one windowed dataset per band
// with `declare_item`. Each dataset reads only the field's box of the band's
// cloud-optimized GeoTIFF and carries the `imagery` table that
// `lunco://scripting/lib/imagery.rhai` groups into acquisitions, so the same
// selection and `SetTerrainImagery` drape work on fetched and pinned bands.
//
//   import "lunco://scripting/lib/stac.rhai" as stac;
//   let area = #{ min_lat: 45.33, min_lon: 19.85, max_lat: 45.36, max_lon: 19.90 };
//   let body = stac::search_body("sentinel-2-l2a", area, "2025-05-01", "2025-05-31", 20.0, 20);
//   let id = http_request(api + "/search", body);
//   // ... when http_result(id) is ok:
//   let item = stac::items(reply.text)[0];
//   let ids = stac::declare_item(item, #{ B04: "red", B08: "nir", SCL: "scl" }, area);
//   for id in ids.values() { cmd("RequestDataset", #{ id: id }); }

/// The body of a STAC API `POST <api>/search`: one collection, the box
/// `area` (`#{min_lat, min_lon, max_lat, max_lon}`), dates `first..=last`
/// (`YYYY-MM-DD`), cloud cover at most `max_cloud_cover` percent, oldest
/// first, at most `limit` items.
fn search_body(collection, area, first, last, max_cloud_cover, limit) {
    #{
        collections: [collection],
        bbox: [area.min_lon, area.min_lat, area.max_lon, area.max_lat],
        datetime: first + "T00:00:00Z/" + last + "T23:59:59Z",
        query: #{ "eo:cloud_cover": #{ lte: max_cloud_cover } },
        sortby: [#{ field: "properties.datetime", direction: "asc" }],
        limit: limit
    }
}

/// The items of a STAC search reply (its JSON text), oldest first:
/// `[#{id, datetime, cloud_cover, assets: #{key: #{href, scale, offset}}}]`.
/// `cloud_cover`, `scale` and `offset` are unit when the item does not state
/// them. A reply that is not a FeatureCollection is an error.
fn items(text) {
    let reply = parse_json(text);
    if type_of(reply) != "map" || reply.type != "FeatureCollection" {
        throw "a STAC search reply is a FeatureCollection";
    }
    let found = [];
    for feature in reply.features {
        let properties = feature.properties;
        let assets = #{};
        for key in feature.assets.keys() {
            let asset = feature.assets[key];
            let entry = #{ href: asset.href, scale: (), offset: () };
            let bands = asset["raster:bands"];
            if type_of(bands) == "array" && !bands.is_empty() {
                entry.scale = bands[0].scale;
                entry.offset = bands[0].offset;
            }
            assets[key] = entry;
        }
        found.push(#{
            id: feature.id,
            datetime: properties.datetime,
            cloud_cover: properties["eo:cloud_cover"],
            assets: assets
        });
    }
    found.sort(|a, b| if a.datetime < b.datetime { -1 } else if a.datetime > b.datetime { 1 } else { 0 });
    found
}

/// `text` with every character other than a letter, digit, `_`, `-` or `.`
/// replaced by `_`, as a dataset key or path segment.
fn safe_name(text) {
    let name = "";
    for c in text.chars() {
        name += if ('a' <= c && c <= 'z') || ('A' <= c && c <= 'Z') || ('0' <= c && c <= '9')
            || c == '_' || c == '-' || c == '.' { c } else { '_' };
    }
    name
}

/// The dataset key of `band` of `item`.
fn dataset_key(item, band) { safe_name(item.id + "_" + band) }

/// `declare_dataset` entries for the bands of `item`, keyed by dataset key.
/// `bands` maps an imagery band name to the item's asset key, for example
/// `#{ B04: "red", B08: "nir", SCL: "scl" }`. Each entry reads only `area` of
/// its band and carries the `imagery` table `imagery.rhai` reads; the
/// reflectance scale and offset come from the first requested asset that
/// states them. A missing asset is an error naming it.
fn band_entries(item, bands, area) {
    let scale = ();
    let offset = ();
    for band in bands.keys() {
        let asset = item.assets[bands[band]];
        if asset == () {
            throw `STAC item ${item.id} has no asset ${bands[band]} for band ${band}`;
        }
        if scale == () && asset.scale != () {
            scale = asset.scale;
            offset = asset.offset;
        }
    }
    let entries = #{};
    for band in bands.keys() {
        let imagery = #{ scene: item.id, datetime: item.datetime, band: band };
        if item.cloud_cover != () { imagery.cloud_cover = item.cloud_cover; }
        if scale != () { imagery.reflectance_scale = scale; }
        if offset != () { imagery.reflectance_offset = offset; }
        entries[dataset_key(item, band)] = #{
            name: item.id + " " + band,
            url: item.assets[bands[band]].href,
            dest: "imagery/" + safe_name(item.id) + "/" + band + ".tif",
            window: #{
                min_lat: area.min_lat, min_lon: area.min_lon,
                max_lat: area.max_lat, max_lon: area.max_lon
            },
            imagery: imagery
        };
    }
    entries
}

/// Declare the band datasets of `item` for the calling Twin (see
/// `band_entries`); returns `#{band: dataset id}` for `RequestDataset`.
fn declare_item(item, bands, area) {
    let entries = band_entries(item, bands, area);
    let ids = #{};
    for key in entries.keys() {
        ids[entries[key].imagery.band] = declare_dataset(key, entries[key]);
    }
    ids
}
