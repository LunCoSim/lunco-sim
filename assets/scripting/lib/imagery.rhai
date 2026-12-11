// Dated satellite imagery selection for DEM terrains.
//
// Data, not code, decides what is draped. A Twin pins each band raster as an
// ordinary dataset in its `Assets.toml` and tags it with an `[<id>.imagery]`
// domain table:
//
//   [s2_20250512_b04.imagery]
//   scene = "S2B_MSIL2A_20250512T094039_N0511_R036_T34TDR"
//   datetime = "2025-05-12T09:40:39Z"
//   band = "B04"            # B04 red, B08 near infrared, SCL classes
//   cloud_cover = 12.4      # percent, from the product metadata
//   reflectance_scale = 0.0001
//   reflectance_offset = -0.1
//
// `query("ListDatasets", #{})` returns those tables as `metadata.imagery`
// beside each dataset's `artifact_uri`. These functions group the rows into
// acquisitions, choose one by date and cloud cover, and build the
// `SetTerrainImagery` command that the terrain owner executes. Replays read
// the same pinned artifacts, so the selection and the drape are reproducible
// offline.

/// Sentinel-2 L2A scene-classification values that hide a texel: no data,
/// saturated/defective, cloud shadow, cloud (medium, high), thin cirrus.
fn l2a_masked_classes() { [0, 1, 3, 8, 9, 10] }

/// Group dataset rows (the `datasets` array of `ListDatasets`) into
/// acquisitions ordered by datetime:
/// `[#{scene, datetime, cloud_cover, reflectance_scale, reflectance_offset,
///    bands: #{B04: uri, ...}}]`. Rows without an available artifact are
/// skipped; conflicting metadata within one scene is an error.
fn acquisitions(datasets) {
    let scenes = #{};
    for row in datasets {
        let meta = row.metadata;
        if meta == () || !meta.contains("imagery") || row.artifact_uri == () { continue; }
        let imagery = meta.imagery;
        let id = imagery.scene;
        if !scenes.contains(id) {
            scenes[id] = #{
                scene: id,
                datetime: imagery.datetime,
                cloud_cover: imagery.cloud_cover,
                reflectance_scale: imagery.reflectance_scale,
                reflectance_offset: imagery.reflectance_offset,
                bands: #{}
            };
        }
        let acquisition = scenes[id];
        if acquisition.datetime != imagery.datetime {
            throw `imagery scene ${id} has bands with different datetimes`;
        }
        if acquisition.bands.contains(imagery.band) {
            throw `imagery scene ${id} declares band ${imagery.band} twice`;
        }
        acquisition.bands[imagery.band] = row.artifact_uri;
        scenes[id] = acquisition;
    }
    let ordered = scenes.values();
    ordered.sort(|a, b| if a.datetime < b.datetime { -1 } else if a.datetime > b.datetime { 1 } else { 0 });
    ordered
}

/// The latest acquisition on or before `date` (an ISO-8601 prefix, compared
/// lexically) whose cloud cover is at most `max_cloud_cover` percent and that
/// carries every band in `bands`; `()` when none qualifies.
fn acquisition_on_or_before(acquisitions, date, max_cloud_cover, bands) {
    let chosen = ();
    for acquisition in acquisitions {
        if acquisition.datetime.sub_string(0, date.len) > date { continue; }
        if acquisition.cloud_cover > max_cloud_cover { continue; }
        if !bands.all(|band| acquisition.bands.contains(band)) { continue; }
        chosen = acquisition;
    }
    chosen
}

/// `SetTerrainImagery` arguments draping the NDVI of `acquisition`, masked by
/// its scene classification when the acquisition carries one.
fn ndvi_request(acquisition, opacity, resolution) {
    let request = #{
        product: "ndvi",
        red: acquisition.bands.B04,
        nir: acquisition.bands.B08,
        mask_classes: l2a_masked_classes(),
        reflectance_scale: acquisition.reflectance_scale,
        reflectance_offset: acquisition.reflectance_offset,
        range_min: -0.1,
        range_max: 0.8,
        resolution: resolution,
        opacity: opacity,
        label: acquisition.scene
    };
    if acquisition.bands.contains("SCL") { request.classes = acquisition.bands.SCL; }
    request
}

/// The published imagery state of the first DEM terrain, or `()` before any
/// request.
fn terrain_imagery() {
    let terrains = query("TerrainImagery", #{}).terrains;
    if terrains.is_empty() { () } else { terrains[0] }
}
